// SPDX-License-Identifier: BSD-3-Clause
// Copyright (c) Qualcomm Technologies, Inc. and/or its subsidiaries.
use anyhow::{Result, bail};
use serial2::{self, SerialPort};
use std::io::{BufRead, Read, Write};
use std::time::Duration;

use crate::types::QdlReadWrite;

pub struct QdlSerialConfig {
    serport: SerialPort,
    buf: Vec<u8>,
    pos: usize,
    cap: usize,
}

impl Write for QdlSerialConfig {
    fn write(&mut self, buf: &[u8]) -> Result<usize, std::io::Error> {
        self.serport.write(buf)
    }
    fn flush(&mut self) -> Result<(), std::io::Error> {
        self.serport.flush()
    }
}

impl Read for QdlSerialConfig {
    fn read(&mut self, out: &mut [u8]) -> Result<usize, std::io::Error> {
        // Drain internal buffer first
        if self.pos < self.cap {
            let n = std::cmp::min(out.len(), self.cap - self.pos);
            out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
            self.pos += n;
            return Ok(n);
        }
        // Otherwise, read directly from serial port
        self.serport.read(out)
    }
}

impl BufRead for QdlSerialConfig {
    fn fill_buf(&mut self) -> Result<&[u8], std::io::Error> {
        if self.pos >= self.cap {
            self.pos = 0;
            self.cap = 0;
            if self.buf.is_empty() {
                self.buf.resize(4096, 0);
            }
            {
                let n = self.serport.read(&mut self.buf)?;
                self.cap = n;
            }
        }
        Ok(&self.buf[self.pos..self.cap])
    }

    fn consume(&mut self, amt: usize) {
        self.pos = std::cmp::min(self.pos + amt, self.cap);
    }
}

impl QdlReadWrite for QdlSerialConfig {}

pub fn setup_serial_device(dev_path: Option<String>) -> Result<QdlSerialConfig> {
    if dev_path.is_none() {
        bail!("Serial port path unspecified");
    }
    let path = dev_path.unwrap();

    let mut serport = SerialPort::open(&path, |s| Ok(s))?;
    if let Ok(mut settings) = serport.get_configuration() {
        settings.set_raw();
        let _ = settings.set_baud_rate(115200);
        if let Err(e) = serport.set_configuration(&settings) {
            eprintln!("[qdl] serial: best-effort termios apply on {path} failed ({e}); proceeding");
        }
    }
    // Windows raw mode clears both lines. Some QDLoader drivers gate reads on
    // them. Sessions worked without them before, so a driver that refuses the
    // request is not a reason to fail.
    #[cfg(windows)]
    for (line, result) in [
        ("DTR", serport.set_dtr(true)),
        ("RTS", serport.set_rts(true)),
    ] {
        if let Err(e) = result {
            eprintln!("[qdl] serial: asserting {line} on {path} failed ({e}); proceeding");
        }
    }
    serport.set_read_timeout(Duration::from_secs(10))?;
    serport.set_write_timeout(Duration::from_secs(10))?;

    Ok(QdlSerialConfig {
        serport,
        buf: Vec::new(),
        pos: 0,
        cap: 0,
    })
}
