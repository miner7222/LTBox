// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) Qualcomm Technologies, Inc. and/or its subsidiaries.
use anyhow::{Context, Result, bail};
use nusb::{
    self, Device, DeviceInfo, MaybeFuture,
    descriptors::TransferType,
    io::{EndpointRead, EndpointWrite},
    transfer::Direction,
};
use std::{
    io::{BufRead, Error, ErrorKind, Read, Write},
    time::Duration,
};

use crate::types::QdlReadWrite;

pub struct QdlUsbConfig {
    _dev: nusb::Device,
    reader: EndpointRead<nusb::transfer::Bulk>,
    writer: EndpointWrite<nusb::transfer::Bulk>,
    buf: Vec<u8>,
    pos: usize,
    cap: usize,
}

// TODO: timeouts?
impl Write for QdlUsbConfig {
    fn write(&mut self, buf: &[u8]) -> Result<usize, std::io::Error> {
        self.writer.write_all(buf)?;
        // Terminate once per payload (including any ZLP) but do not wait for
        // completion: a loader may hold OUT until the host reads its reply.
        // A failed transfer surfaces at the next write or response read.
        self.writer.submit_end();
        Ok(buf.len())
    }

    fn flush(&mut self) -> Result<(), std::io::Error> {
        self.writer.flush()
    }
}
impl Read for QdlUsbConfig {
    fn read(&mut self, out: &mut [u8]) -> Result<usize, std::io::Error> {
        // Drain internal buffer first
        if self.pos < self.cap {
            let n = std::cmp::min(out.len(), self.cap - self.pos);
            out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
            self.pos += n;
            return Ok(n);
        }
        // Otherwise, read directly from USB
        self.reader.read(out)
    }
}

impl BufRead for QdlUsbConfig {
    fn fill_buf(&mut self) -> Result<&[u8], std::io::Error> {
        if self.pos >= self.cap {
            self.pos = 0;
            self.cap = 0;
            if self.buf.is_empty() {
                self.buf.resize(4096, 0);
            }
            {
                let n = self.reader.read(&mut self.buf)?;
                self.cap = n;
            }
        }
        Ok(&self.buf[self.pos..self.cap])
    }

    fn consume(&mut self, amt: usize) {
        self.pos = std::cmp::min(self.pos + amt, self.cap);
    }
}

impl QdlReadWrite for QdlUsbConfig {}

const USB_VID_QCOM: u16 = 0x05c6;
const USB_PID_EDL: [u16; 2] = [0x9008 /* EDL */, 0x900e /* Ramdump */];
const INTF_DESC_PROTO_CODES: [u8; 4] = [0x10, 0x11, 0x13, 0xFF];

fn find_usb_handle_by_sn(
    devices: &mut dyn Iterator<Item = DeviceInfo>,
    serial_no: String,
) -> Result<Device> {
    let mut matches = Vec::new();

    for d in devices {
        if let Some(prod_str) = d.product_string() {
            let Some(sn_pos) = prod_str.find("_SN:") else {
                println!(
                    "Found an EDL device without a '_SN:' fragment in the product string, skipping"
                );
                continue;
            };
            let sn = &prod_str[sn_pos + "_SN:".len()..];
            if sn.eq_ignore_ascii_case(&serial_no) {
                matches.push(d);
            }
        }
    }

    if matches.is_empty() {
        bail!(
            "Found no devices in EDL mode with serial number {}",
            serial_no
        );
    }
    Ok(select_single_edl(matches)?.open().wait()?)
}

/// Select before opening or claiming any device, even when serials are duplicated.
fn select_single_edl<T>(devices: impl IntoIterator<Item = T>) -> Result<T> {
    let mut devices = devices.into_iter();
    let first = devices.next().context("Found no devices in EDL mode")?;
    if devices.next().is_some() {
        bail!("Multiple EDL devices found. Disconnect other devices and try again.");
    }
    Ok(first)
}

pub fn setup_usb_device(serial_no: Option<String>) -> Result<QdlUsbConfig> {
    let mut devices = nusb::list_devices()
        .wait()
        .context("Failed to enumerate USB devices")?
        .filter(|d| d.vendor_id() == USB_VID_QCOM && USB_PID_EDL.contains(&d.product_id()));

    let dev = match serial_no {
        Some(s) => find_usb_handle_by_sn(&mut devices, s)?,
        None => {
            let d = select_single_edl(devices)?;
            d.open().wait()?
        }
    };

    setup_usb_device_from_device(dev)
}

fn bulk_endpoints(
    endpoints: impl IntoIterator<Item = (Direction, TransferType, u8, usize)>,
) -> Result<(u8, u8)> {
    let mut input = None;
    let mut output = None;
    for (direction, kind, address, max_packet_size) in endpoints {
        if kind != TransferType::Bulk || max_packet_size == 0 {
            continue;
        }
        match direction {
            Direction::In => input.get_or_insert(address),
            Direction::Out => output.get_or_insert(address),
        };
        if let (Some(input), Some(output)) = (input, output) {
            return Ok((input, output));
        }
    }
    Err(Error::from(ErrorKind::NotFound)).context("Missing bulk IN or OUT endpoint")
}

#[cfg(test)]
mod selection_tests {
    use super::{
        Direction::*, INTF_DESC_PROTO_CODES, TransferType::*, bulk_endpoints, select_single_edl,
    };

    #[test]
    fn accepts_sahara_protocol_13() {
        assert!(INTF_DESC_PROTO_CODES.contains(&0x13));
    }

    #[test]
    fn skips_zero_packet_size_endpoints() {
        let input = (In, Bulk, 0x81, 512);
        let output = (Out, Bulk, 2, 512);
        let bad_in = (In, Bulk, 0x83, 0);
        let bad_out = (Out, Bulk, 4, 0);
        assert!(bulk_endpoints([bad_in, output]).is_err());
        assert!(bulk_endpoints([input, bad_out]).is_err());
        assert_eq!(
            bulk_endpoints([bad_in, bad_out, input, output]).unwrap(),
            (0x81, 2)
        );
    }

    #[test]
    fn requires_bulk_endpoints_in_both_directions() {
        let incomplete = [
            (In, Bulk, 0x81, 512),
            (In, Bulk, 0x82, 512),
            (Out, Interrupt, 3, 64),
        ];
        assert!(bulk_endpoints(incomplete).is_err());
        assert!(bulk_endpoints([(Out, Bulk, 3, 512)]).is_err());
        assert_eq!(
            bulk_endpoints(incomplete.into_iter().chain([(Out, Bulk, 4, 512)])).unwrap(),
            (0x81, 4)
        );
    }

    #[test]
    fn ambiguous_enumeration_never_selects_the_first_device() {
        assert!(select_single_edl::<u8>([]).is_err());
        assert_eq!(select_single_edl([7]).unwrap(), 7);
        for devices in [[1, 2], [2, 1], [1, 1]] {
            let error = select_single_edl(devices).unwrap_err().to_string();
            assert!(error.contains("Multiple EDL devices"));
        }
    }
}

fn setup_usb_device_from_device(dev: Device) -> Result<QdlUsbConfig> {
    let cfg_desc = dev.active_configuration()?;
    let (intf_desc, (in_ep, out_ep)) = cfg_desc
        .interface_alt_settings()
        .filter(|d| {
            d.class() == 0xFF
                && d.subclass() == 0xFF
                && INTF_DESC_PROTO_CODES.contains(&d.protocol())
                && d.num_endpoints() >= 2
        })
        .find_map(|d| {
            let endpoints = d.endpoints().map(|e| {
                (
                    e.direction(),
                    e.transfer_type(),
                    e.address(),
                    e.max_packet_size(),
                )
            });
            let pair = bulk_endpoints(endpoints).ok()?;
            Some((d, pair))
        })
        .ok_or_else(|| Error::from(ErrorKind::NotFound))
        .context("No EDL interface with both bulk IN and OUT endpoints")?;

    // Make sure we can actually poke at the device
    let intf = dev
        .detach_and_claim_interface(intf_desc.interface_number())
        .wait()
        .with_context(|| format!("Couldn't claim interface{}", intf_desc.interface_number()))?;

    let mut rd = intf.endpoint(in_ep)?.reader(1024 * 1024);
    let mut wr = intf.endpoint(out_ep)?.writer(1024 * 1024);

    rd.set_read_timeout(Duration::from_secs(10));
    wr.set_write_timeout(Duration::from_secs(10));

    Ok(QdlUsbConfig {
        _dev: dev,
        reader: rd,
        writer: wr,
        buf: Vec::new(),
        pos: 0,
        cap: 0,
    })
}

/// Open an EDL device at a known physical USB location.
pub fn setup_usb_device_at(bus_id: &str, port_numbers: &[u8]) -> Result<QdlUsbConfig> {
    let mut devices = nusb::list_devices().wait()?.filter(|d| {
        d.vendor_id() == USB_VID_QCOM
            && USB_PID_EDL.contains(&d.product_id())
            && d.bus_id() == bus_id
            && d.port_chain() == port_numbers
    });

    let Some(info) = devices.next() else {
        bail!(
            "Found no EDL device at USB bus {bus_id:?} ports {:?}",
            port_numbers
        );
    };
    if devices.next().is_some() {
        bail!("multiple EDL devices matched one USB location");
    }

    setup_usb_device_from_device(info.open().wait()?)
}
