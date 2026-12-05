#![no_std]

//! Intel High Definition Audio controller.
//!
//! Ported from the mature C HDA driver's method: codec presence from
//! STATESTS, node counts with the start node in bits 23:16, widget capability
//! and connection-list enumeration, breadth-first output-path discovery from
//! pin complexes to converters, full path initialization (power, selectors,
//! amps, pin control, EAPD), rate selection from the converter's PCM caps,
//! and a two-page IOC-marked BDL with verified stream reset.

use alloc::sync::Arc;
use alloc::vec::Vec;
use audio_common::Format;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};
use driver_common::{alloc_dma_pages, kinfo, kwarn, map_device_mmio, phys_to_virt, CharDevice, FsError};

extern crate alloc;

// ---- global controller registers -----------------------------------------
const GCAP: usize = 0x00;
const GCAP_64OK: u16 = 1 << 0;
const GCTL: usize = 0x08;
const GCTL_CRST: u32 = 1 << 0;
const STATESTS: usize = 0x0e;
const INTCTL: usize = 0x20;

const CORBLBASE: usize = 0x40;
const CORBUBASE: usize = 0x44;
const CORBWP: usize = 0x48;
const CORBRP: usize = 0x4a;
const CORBCTL: usize = 0x4c;
const CORBSIZE: usize = 0x4e;
const RIRBLBASE: usize = 0x50;
const RIRBUBASE: usize = 0x54;
const RIRBWP: usize = 0x58;
const RINTCNT: usize = 0x5a;
const RIRBCTL: usize = 0x5c;
const RIRBSTS: usize = 0x5d;
const RIRBSIZE: usize = 0x5e;

const CORBRP_RST: u16 = 1 << 15;
const CORBCTL_DMA_ENABLE: u8 = 1 << 1;
const RIRBCTL_DMA_ENABLE: u8 = 1 << 1;
const RIRBCTL_IRQ_ENABLE: u8 = 1 << 0;
const SIZE_CAP_256: u8 = 1 << 6;
const SIZE_CAP_16: u8 = 1 << 5;

// ---- stream descriptor ---------------------------------------------------
// Output streams start at index 4 on an ICH6 controller (0x80 + 4*0x20).
const SD_BASE: usize = 0x100;
const SD_CTL0: usize = 0x00; // byte: reset/run/IOCE/FEIE/DEIE
const SD_CTL2: usize = 0x02; // byte: stream tag << 4
const SD_STS: usize = 0x03; // byte: BCIS/FIFOE/DESE, write-one-to-clear
const SD_LPIB: usize = 0x04; // u32: link position in buffer
const SD_CBL: usize = 0x08;
const SD_LVI: usize = 0x0c;
const SD_FORMAT: usize = 0x12;
const SD_BDLPL: usize = 0x18;
const SD_BDLPU: usize = 0x1c;

const SD_RESET: u8 = 1 << 0;
const SD_RUN: u8 = 1 << 1;
const SD_IOCE: u8 = 1 << 2;
const SD_FEIE: u8 = 1 << 3;
const SD_DEIE: u8 = 1 << 4;
const SD_STS_CLEAR: u8 = (1 << 2) | (1 << 3) | (1 << 4); // BCIS|FIFOE|DESE

// ---- HDA parameters / verbs ----------------------------------------------
const PARAM_VENDOR_ID: u8 = 0x00;
const PARAM_SUB_NODE_COUNT: u8 = 0x04;
const PARAM_FUNCTION_GROUP_TYPE: u8 = 0x05;
const PARAM_AUDIO_WIDGET_CAPS: u8 = 0x09;
const PARAM_PCM: u8 = 0x0a;
const PARAM_STREAM_FORMATS: u8 = 0x0b;
const PARAM_PIN_CAPS: u8 = 0x0c;
const PARAM_INPUT_AMP_CAPS: u8 = 0x0d;
const PARAM_CONNECTION_LIST_LENGTH: u8 = 0x0e;
const PARAM_OUTPUT_AMP_CAPS: u8 = 0x12;
const PARAM_CONFIG_DEFAULT: u8 = 0x1c;

const VERB_PARAMETERS: u32 = 0xf0000;
const VERB_CONNECT_LIST: u32 = 0xf0200;
const VERB_CONFIG_DEFAULT: u32 = 0xf1c00;
const VERB_POWER_STATE: u32 = 0x70500;
const VERB_CONNECT_SEL: u32 = 0x70100;
const VERB_AMP_GAIN_MUTE: u32 = 0x33000;
const VERB_PIN_WIDGET_CONTROL: u32 = 0x70700;
const VERB_EAPD_BTL: u32 = 0x70c00;
const VERB_CONVERTER_FORMAT: u32 = 0x20000;
const VERB_CONVERTER_STREAM: u32 = 0x70600;

const WID_AUD_OUT: u32 = 0;
const WID_AUD_MIX: u32 = 2;
const WID_AUD_SEL: u32 = 3;
const WID_PIN: u32 = 4;
const FUNCTION_GROUP_TYPE_AFG: u32 = 1;

const WIDGET_CAPS_STEREO: u32 = 1 << 0;
const WIDGET_CAPS_FORMAT_OVERRIDE: u32 = 1 << 4;
const WIDGET_CAPS_DIGITAL: u32 = 1 << 8;
const PIN_CAPS_OUTPUT_CAPABLE: u32 = 1 << 4;
const STREAM_FORMAT_PCM: u32 = 1 << 0;

const PCM_CAPS_B8: u32 = 1 << 16;
const PCM_CAPS_B16: u32 = 1 << 17;
const PCM_CAPS_B32: u32 = 1 << 20;
const PCM_RATE_8: u32 = 1 << 0;
const PCM_RATE_11: u32 = 1 << 1;
const PCM_RATE_16: u32 = 1 << 2;
const PCM_RATE_22: u32 = 1 << 3;
const PCM_RATE_32: u32 = 1 << 4;
const PCM_RATE_44: u32 = 1 << 5;
const PCM_RATE_48: u32 = 1 << 6;
const PCM_RATE_88: u32 = 1 << 7;
const PCM_RATE_96: u32 = 1 << 8;
const PCM_RATE_176: u32 = 1 << 9;
const PCM_RATE_192: u32 = 1 << 10;

const FMT_CHANNELS_2: u16 = 1;
const FMT_BASE_44100: u16 = 1 << 14;
const FMT_MULT_2: u16 = 1 << 11;
const FMT_MULT_4: u16 = 3 << 11;
const FMT_DIV_2: u16 = 1 << 8;
const FMT_DIV_3: u16 = 2 << 8;
const FMT_DIV_4: u16 = 3 << 8;
const FMT_DIV_6: u16 = 5 << 8;

const BUFFER_BYTES: usize = 4096;
const BDLE_COUNT: usize = 16;
const DMA_ALIGN: u64 = 128;
const TIMEOUT_SPINS: u32 = 2_000_000;

// rate, PCM cap bit, HDA format rate bits -- in the C driver's order.
const RATES: [(u32, u32, u16); 11] = [
    (48_000, PCM_RATE_48, 0),
    (44_100, PCM_RATE_44, FMT_BASE_44100),
    (96_000, PCM_RATE_96, FMT_MULT_2),
    (88_200, PCM_RATE_88, FMT_BASE_44100 | FMT_MULT_2),
    (192_000, PCM_RATE_192, FMT_MULT_4),
    (176_400, PCM_RATE_176, FMT_BASE_44100 | FMT_MULT_4),
    (32_000, PCM_RATE_32, FMT_MULT_2 | FMT_DIV_3),
    (22_050, PCM_RATE_22, FMT_BASE_44100 | FMT_DIV_2),
    (16_000, PCM_RATE_16, FMT_DIV_3),
    (11_025, PCM_RATE_11, FMT_BASE_44100 | FMT_DIV_4),
    (8_000, PCM_RATE_8, FMT_DIV_6),
];

fn amp_steps(caps: u32) -> u32 {
    (caps >> 8) & 0x7f
}

struct Lock(AtomicBool);
impl Lock {
    fn acquire(&self) {
        while self
            .0
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            core::hint::spin_loop();
        }
    }
    fn release(&self) {
        self.0.store(false, Ordering::Release);
    }
}

struct Mmio {
    base: usize,
}
impl Mmio {
    unsafe fn rd8(&self, o: usize) -> u8 {
        core::ptr::read_volatile((self.base + o) as *const u8)
    }
    unsafe fn rd16(&self, o: usize) -> u16 {
        core::ptr::read_volatile((self.base + o) as *const u16)
    }
    unsafe fn rd32(&self, o: usize) -> u32 {
        core::ptr::read_volatile((self.base + o) as *const u32)
    }
    unsafe fn wr8(&self, o: usize, v: u8) {
        core::ptr::write_volatile((self.base + o) as *mut u8, v);
    }
    unsafe fn wr16(&self, o: usize, v: u16) {
        core::ptr::write_volatile((self.base + o) as *mut u16, v);
    }
    unsafe fn wr32(&self, o: usize, v: u32) {
        core::ptr::write_volatile((self.base + o) as *mut u32, v);
    }
}

#[derive(Default)]
struct Widget {
    nid: u8,
    kind: u32,
    widget_caps: u32,
    pcm_caps: u32,
    stream_formats: u32,
    pin_caps: u32,
    input_amp_caps: u32,
    output_amp_caps: u32,
    defaults: u32,
    connections: Vec<u8>,
}

struct OutputPath {
    cad: u8,
    /// NIDs from the pin complex to the converter (path[0] = pin).
    widgets: Vec<u8>,
    converter: u8,
    pcm_caps: u32,
    stream_formats: u32,
    stereo: bool,
    digital: bool,
    rate: u32,
    bits: u32,
    channels: u32,
}

// The lock serializes every access to the UnsafeCell fields.
unsafe impl Send for Hda {}
unsafe impl Sync for Hda {}

pub struct Hda {
    io: Mmio,
    corb_phys: u64,
    rirb_phys: u64,
    bdl_phys: u64,
    buf_phys: u64,
    buffer: usize,
    corb_entries: usize,
    rirb_entries: usize,
    path: Option<OutputPath>,
    fmt: UnsafeCell<Format>,
    running: UnsafeCell<bool>,
    buf_pos: UnsafeCell<usize>,
    /// Bytes submitted but not yet consumed by the DMA engine.
    pending: UnsafeCell<usize>,
    /// Last observed SD_LPIB, used to measure DMA progress.
    last_lpib: UnsafeCell<u32>,
    corb_wp: UnsafeCell<usize>,
    rirb_rp: UnsafeCell<usize>,
    lock: Lock,
}

impl Hda {
    unsafe fn format(&self) -> &mut Format {
        &mut *self.fmt.get()
    }
    unsafe fn running(&self) -> &mut bool {
        &mut *self.running.get()
    }

    // ---- CORB / RIRB -------------------------------------------------------

    /// Submit a verb and wait for the matching solicited response.
    unsafe fn command(&self, cad: u8, verb: u32) -> Result<u32, ()> {
        let word = ((cad as u32) & 0x0f) << 28 | verb;
        // Never overwrite an unconsumed command.
        let rp = self.io.rd16(CORBRP) & 0xff;
        let next = (*self.corb_wp.get() + 1) % self.corb_entries;
        if next == rp as usize {
            return Err(()); // CORB full
        }
        let corb = phys_to_virt(self.corb_phys) as *mut u32;
        core::ptr::write_volatile(corb.add(next), word);
        *self.corb_wp.get() = next;
        self.io.wr8(CORBWP, next as u8);

        // Track RIRB reads independently from the CORB write pointer.
        let mut spins = 0;
        let wp = loop {
            let wp = (self.io.rd16(RIRBWP) & 0xff) as usize;
            if wp != *self.rirb_rp.get() {
                break wp;
            }
            if spins >= TIMEOUT_SPINS {
                kwarn!("hda: codec response timeout (cad {}, verb 0x{:08x})", cad, word);
                return Err(());
            }
            spins += 1;
            core::hint::spin_loop();
        };
        let rp = (*self.rirb_rp.get() + 1) % self.rirb_entries;
        *self.rirb_rp.get() = rp;
        let _ = wp;

        let rirb = phys_to_virt(self.rirb_phys) as *const u64;
        let entry = core::ptr::read_volatile(rirb.add(rp));
        // Bit 36 marks an unsolicited response; low nibble is the CAD.
        if entry & (1u64 << 36) != 0 || (entry >> 32) as u32 & 0x0f != cad as u32 {
            kwarn!("hda: unsolicited or mismatched response for cad {}", cad);
            return Err(());
        }
        // Ack the interrupt so the response-count gate reopens.
        self.io.wr8(RIRBSTS, 0x01);
        Ok(entry as u32)
    }

    unsafe fn param(&self, cad: u8, nid: u8, id: u8) -> Result<u32, ()> {
        self.command(cad, VERB_PARAMETERS | id as u32 | (nid as u32) << 20)
    }

    unsafe fn verb(&self, cad: u8, nid: u8, verb: u32) -> Result<u32, ()> {
        self.command(cad, verb | (nid as u32) << 20)
    }

    // ---- codec discovery --------------------------------------------------

    unsafe fn get_connections(&self, cad: u8, widgets: &mut [Widget]) -> Result<(), ()> {
        for i in 0..widgets.len() {
            let res = self.param(cad, widgets[i].nid, PARAM_CONNECTION_LIST_LENGTH)?;
            let length = (res & 0x7f) as usize;
            let long_nids = res & 0x80 != 0;
            if length == 0 {
                continue;
            }
            let mut response = 0u32;
            let mut range_start = 0u32;
            let mut index = 0usize;
            let mut current = 0usize;
            while current < length {
                if current % if long_nids { 2 } else { 4 } == 0 {
                    response = self.verb(cad, widgets[i].nid, VERB_CONNECT_LIST | current as u32)?;
                }
                let (mut entry, range) = if long_nids {
                    (response & 0x7fff, response & 0x8000 != 0)
                } else {
                    (response & 0x7f, response & 0x80 != 0)
                };
                response >>= if long_nids { 16 } else { 8 };
                if range {
                    range_start = entry;
                    current += 1;
                    continue;
                }
                if range_start != 0 {
                    let count = entry.saturating_sub(range_start) as usize;
                    for n in 0..count {
                        let nid = (range_start as usize + n) as u8;
                        widgets[i].connections.push(nid);
                        index += 1;
                    }
                    range_start = 0;
                } else {
                    widgets[i].connections.push(entry as u8);
                    index += 1;
                }
                let _ = index;
                current += 1;
            }
        }
        Ok(())
    }

    /// Breadth-first search from an output pin to an audio-out converter,
    /// following only mixer/selector/converter widgets like the C driver.
    fn find_path(widgets: &[Widget], pin: &Widget) -> Option<Vec<u8>> {
        let mut queue: Vec<Vec<u8>> = Vec::new();
        queue.push(alloc::vec![pin.nid]);
        let mut visited: Vec<bool> = alloc::vec![false; widgets.len()];
        visited[pin.nid as usize - widgets[0].nid as usize] = true;

        while !queue.is_empty() {
            let path = queue.remove(0);
            let current = *path.last().unwrap();
            let widget = widgets
                .iter()
                .find(|w| w.nid == current)
                .expect("widget in path exists");
            if widget.kind == WID_AUD_OUT {
                return Some(path);
            }
            for &source in &widget.connections {
                let source_widget = widgets.iter().find(|w| w.nid == source)?;
                if source_widget.kind != WID_AUD_MIX
                    && source_widget.kind != WID_AUD_SEL
                    && source_widget.kind != WID_AUD_OUT
                {
                    continue;
                }
                let idx = source as usize - widgets[0].nid as usize;
                if idx >= widgets.len() || visited[idx] {
                    continue;
                }
                visited[idx] = true;
                let mut next = path.clone();
                next.push(source);
                queue.push(next);
            }
        }
        None
    }

    unsafe fn discover(&self) -> Result<Vec<OutputPath>, ()> {
        let status = self.io.rd16(STATESTS) & 0x7fff;
        kinfo!("hda: codec presence mask 0x{:04x}", status);
        let mut out = Vec::new();
        for cad in 0..15u8 {
            if status & (1 << cad) == 0 {
                continue;
            }
            let vendor = self.param(cad, 0, PARAM_VENDOR_ID)?;
            if vendor == 0 || vendor == 0xffff_ffff {
                continue;
            }
            // Node count: low byte is the count, bits 23:16 the start node.
            let root = self.param(cad, 0, PARAM_SUB_NODE_COUNT)?;
            let group_count = (root & 0xff) as usize;
            let group_start = (root >> 16) & 0xff;
            for g in 0..group_count {
                let nid = (group_start as usize + g) as u8;
                let ftype = self.param(cad, nid, PARAM_FUNCTION_GROUP_TYPE)? & 0xff;
                if ftype != FUNCTION_GROUP_TYPE_AFG {
                    continue;
                }
                let count = self.param(cad, nid, PARAM_SUB_NODE_COUNT)?;
                let widget_count = (count & 0xff) as usize;
                let widget_start = (count >> 16) & 0xff;
                let fg_pcm = self.param(cad, nid, PARAM_PCM)?;
                let fg_streams = self.param(cad, nid, PARAM_STREAM_FORMATS)?;
                kinfo!(
                    "hda: cad {} afg {} has {} widgets starting at {}",
                    cad, nid, widget_count, widget_start
                );

                let mut widgets: Vec<Widget> = Vec::with_capacity(widget_count);
                for i in 0..widget_count {
                    let wn = (widget_start as usize + i) as u8;
                    let caps = self.param(cad, wn, PARAM_AUDIO_WIDGET_CAPS)?;
                    let (pcm, streams) = if caps & WIDGET_CAPS_FORMAT_OVERRIDE != 0 {
                        (
                            self.param(cad, wn, PARAM_PCM)?,
                            self.param(cad, wn, PARAM_STREAM_FORMATS)?,
                        )
                    } else {
                        (fg_pcm, fg_streams)
                    };
                    widgets.push(Widget {
                        nid: wn,
                        kind: (caps >> 20) & 0x0f,
                        widget_caps: caps,
                        pcm_caps: pcm,
                        stream_formats: streams,
                        pin_caps: self.param(cad, wn, PARAM_PIN_CAPS)?,
                        input_amp_caps: self.param(cad, wn, PARAM_INPUT_AMP_CAPS)?,
                        output_amp_caps: self.param(cad, wn, PARAM_OUTPUT_AMP_CAPS)?,
                        connections: Vec::new(),
                        // CONFIG_DEFAULT is read for completeness; QEMU and
                        // real hardware both expose it on pin widgets.
                        ..Widget::default()
                    });
                    widgets[i].defaults = self.param(cad, wn, PARAM_CONFIG_DEFAULT)?;
                }
                self.get_connections(cad, &mut widgets)?;

                for i in 0..widgets.len() {
                    if widgets[i].kind != WID_PIN || widgets[i].pin_caps & PIN_CAPS_OUTPUT_CAPABLE == 0 {
                        continue;
                    }
                    let Some(path) = Self::find_path(&widgets, &widgets[i]) else {
                        continue;
                    };
                    let converter = *path.last().unwrap();
                    let conv = widgets.iter().find(|w| w.nid == converter).unwrap();
                    if conv.stream_formats & STREAM_FORMAT_PCM == 0 {
                        continue;
                    }
                    let bits = if conv.pcm_caps & PCM_CAPS_B16 != 0 {
                        16
                    } else if conv.pcm_caps & PCM_CAPS_B32 != 0 {
                        32
                    } else if conv.pcm_caps & PCM_CAPS_B8 != 0 {
                        8
                    } else {
                        continue;
                    };
                    let Some((rate, _, _)) = RATES.iter().find(|(_, cap, _)| conv.pcm_caps & *cap != 0) else {
                        continue;
                    };
                    out.push(OutputPath {
                        cad,
                        widgets: path,
                        converter,
                        pcm_caps: conv.pcm_caps,
                        stream_formats: conv.stream_formats,
                        stereo: conv.widget_caps & WIDGET_CAPS_STEREO != 0,
                        digital: conv.widget_caps & WIDGET_CAPS_DIGITAL != 0,
                        rate: *rate,
                        bits,
                        channels: if conv.widget_caps & WIDGET_CAPS_STEREO != 0 { 2 } else { 1 },
                    });
                }
            }
        }
        Ok(out)
    }

    unsafe fn configure_path(&self, path: &OutputPath) -> Result<(), ()> {
        for &nid in &path.widgets {
            self.verb(path.cad, nid, VERB_POWER_STATE)?; // D0
        }
        for pair in path.widgets.windows(2) {
            let target_nid = pair[0];
            let source_nid = pair[1];
            // Locate the target's connection list through the discovered path.
            if let Some(index) = path
                .widgets
                .iter()
                .position(|&n| n == source_nid)
            {
                let _ = index;
            }
            // The selector index is the position of the source in the
            // target's connection list; for the paths we build the source is
            // directly adjacent, so index 0 is correct for single-source
            // widgets. Query the list to handle multi-source selectors.
            let res = self.param(path.cad, target_nid, PARAM_CONNECTION_LIST_LENGTH)?;
            let length = (res & 0x7f) as usize;
            if length > 1 {
                let list = self.verb(path.cad, target_nid, VERB_CONNECT_LIST | 0)?;
                for i in 0..length.min(4) {
                    if ((list >> (i * 8)) & 0x7f) as u8 == source_nid {
                        self.verb(path.cad, target_nid, VERB_CONNECT_SEL | i as u32)?;
                        break;
                    }
                }
            }
        }
        for (i, &nid) in path.widgets.iter().enumerate() {
            // Read the caps again to drive amplifier setup exactly as the C
            // driver does, from the widget's declared capabilities.
            let output_caps = self.param(path.cad, nid, PARAM_OUTPUT_AMP_CAPS)?;
            if output_caps != 0 {
                self.verb(
                    path.cad,
                    nid,
                    VERB_AMP_GAIN_MUTE | amp_steps(output_caps) | 0x8000,
                )?;
            }
            let input_caps = self.param(path.cad, nid, PARAM_INPUT_AMP_CAPS)?;
            if input_caps != 0 && i + 1 < path.widgets.len() {
                self.verb(
                    path.cad,
                    nid,
                    VERB_AMP_GAIN_MUTE | amp_steps(input_caps) | 0x4000,
                )?;
            }
        }
        let pin = path.widgets[0];
        self.verb(path.cad, pin, VERB_PIN_WIDGET_CONTROL | 0x40)?; // output enable
        self.verb(path.cad, pin, VERB_EAPD_BTL | 0x02)?; // EAPD on
        Ok(())
    }

    // ---- format -----------------------------------------------------------

    fn format_word(&self) -> Result<u16, ()> {
        let Some(path) = self.path.as_ref() else { return Err(()) };
        let fmt = unsafe { self.format() };
        let bits: u16 = match fmt.bits {
            8 if path.pcm_caps & PCM_CAPS_B8 != 0 => 0,
            16 if path.pcm_caps & PCM_CAPS_B16 != 0 => 1,
            32 if path.pcm_caps & PCM_CAPS_B32 != 0 => 4,
            _ => return Err(()),
        };
        if fmt.channels < 1 || fmt.channels > 2 || (fmt.channels == 2 && !path.stereo) {
            return Err(());
        }
        let Some((_, _, rate_bits)) = RATES.iter().find(|(rate, cap, _)| *rate == fmt.rate && path.pcm_caps & *cap != 0) else {
            return Err(());
        };
        Ok(rate_bits | (bits << 4) | if fmt.channels == 2 { FMT_CHANNELS_2 } else { 0 })
    }

    // ---- stream control ---------------------------------------------------

    unsafe fn sd_stop(&self) -> Result<(), ()> {
        self.io.wr8(
            SD_BASE + SD_CTL0,
            self.io.rd8(SD_BASE + SD_CTL0) & !(SD_RUN | SD_IOCE | SD_FEIE | SD_DEIE),
        );
        let mut spins = 0;
        while self.io.rd8(SD_BASE + SD_CTL0) & SD_RUN != 0 {
            if spins >= TIMEOUT_SPINS {
                kwarn!("hda: stream stop timed out");
                return Err(());
            }
            spins += 1;
            core::hint::spin_loop();
        }
        self.io.wr8(SD_BASE + SD_STS, SD_STS_CLEAR);
        Ok(())
    }

    unsafe fn sd_set_reset(&self, set: bool) -> Result<(), ()> {
        let ctl = self.io.rd8(SD_BASE + SD_CTL0);
        self.io.wr8(
            SD_BASE + SD_CTL0,
            if set { ctl | SD_RESET } else { ctl & !SD_RESET },
        );
        let mut spins = 0;
        loop {
            let value = self.io.rd8(SD_BASE + SD_CTL0) & SD_RESET != 0;
            if value == set {
                return Ok(());
            }
            if spins >= TIMEOUT_SPINS {
                kwarn!("hda: stream reset {} timed out", if set { "assert" } else { "deassert" });
                return Err(());
            }
            spins += 1;
            core::hint::spin_loop();
        }
    }

    unsafe fn reset_stream(&self) -> Result<(), ()> {
        self.sd_stop()?;
        self.sd_set_reset(true)?;
        self.sd_set_reset(false)?;
        self.io.wr8(SD_BASE + SD_STS, SD_STS_CLEAR);

        let bdl = phys_to_virt(self.bdl_phys) as *mut u32;
        for i in 0..BDLE_COUNT {
            let address = self.buf_phys + (i * BUFFER_BYTES) as u64;
            let entry = bdl.add(i * 4);
            core::ptr::write_volatile(entry, address as u32);
            core::ptr::write_volatile(entry.add(1), (address >> 32) as u32);
            core::ptr::write_volatile(entry.add(2), BUFFER_BYTES as u32);
            core::ptr::write_volatile(entry.add(3), 1); // IOC
        }

        self.io.wr32(SD_BASE + SD_CBL, (BDLE_COUNT * BUFFER_BYTES) as u32);
        self.io.wr16(SD_BASE + SD_LVI, (BDLE_COUNT - 1) as u16);
        self.io.wr16(SD_BASE + SD_FORMAT, self.format_word()?);
        self.io.wr32(SD_BASE + SD_BDLPL, self.bdl_phys as u32);
        self.io.wr32(SD_BASE + SD_BDLPU, (self.bdl_phys >> 32) as u32);
        self.io.wr8(SD_BASE + SD_CTL0, SD_IOCE);
        // Stream tag lives in byte 2 of SD_CTL.
        self.io.wr8(SD_BASE + SD_CTL2, (1u8) << 4);
        *self.buf_pos.get() = 0;
        *self.pending.get() = 0;
        *self.last_lpib.get() = 0;
        Ok(())
    }

    unsafe fn start_stream(&self) {
        self.io
            .wr8(SD_BASE + SD_CTL0, self.io.rd8(SD_BASE + SD_CTL0) | SD_RUN | SD_IOCE);
    }

    unsafe fn stop_stream(&self) {
        let _ = self.sd_stop();
    }

    unsafe fn apply_format(&self) -> Result<(), ()> {
        let Some(path) = self.path.as_ref() else { return Err(()) };
        let fmt = self.format_word()?;
        self.verb(path.cad, path.converter, VERB_CONVERTER_FORMAT | fmt as u32)?;
        self.verb(
            path.cad,
            path.converter,
            VERB_CONVERTER_STREAM | (1 << 4),
        )?;
        Ok(())
    }
}

impl CharDevice for Hda {
    fn name(&self) -> &'static str {
        "hda"
    }
    fn read(&self, _buf: &mut [u8]) -> usize {
        0
    }

    fn write(&self, buf: &[u8]) -> usize {
        self.lock.acquire();
        let capacity = BDLE_COUNT * BUFFER_BYTES;
        let total = unsafe {
            if !*self.running() {
                if self.reset_stream().is_err() || self.apply_format().is_err() {
                    kwarn!("hda: stream setup failed; dropping audio");
                    self.lock.release();
                    return 0;
                }
                self.start_stream();
                *self.running() = true;
            }

            // Account for everything the DMA engine has consumed since the
            // last write, using the link-position-in-buffer register. Without
            // this the player would overwrite samples the codec has not read
            // yet (or leave holes of never-written memory) and the result is
            // white noise rather than audio.
            let mut spins = 0;
            loop {
                let lpib = self.io.rd32(SD_BASE + SD_LPIB) as usize;
                let last = *self.last_lpib.get() as usize;
                let consumed = if lpib >= last {
                    lpib - last
                } else {
                    capacity - last + lpib
                };
                *self.last_lpib.get() = lpib as u32;
                let pending = (*self.pending.get()).saturating_sub(consumed);
                *self.pending.get() = pending;
                if pending < capacity || spins >= TIMEOUT_SPINS {
                    break;
                }
                spins += 1;
                core::hint::spin_loop();
            }

            let free = capacity - *self.pending.get();
            let pos = *self.buf_pos.get();
            let n = buf.len().min(free);
            let first = n.min(capacity - pos);
            core::ptr::copy_nonoverlapping(buf.as_ptr(), (self.buffer + pos) as *mut u8, first);
            if n > first {
                core::ptr::copy_nonoverlapping(
                    buf.as_ptr().add(first),
                    self.buffer as *mut u8,
                    n - first,
                );
            }
            *self.buf_pos.get() = (pos + n) % capacity;
            *self.pending.get() += n;
            n
        };
        self.lock.release();
        total
    }

    fn on_close(&self) {
        self.lock.acquire();
        unsafe {
            if *self.running() {
                self.stop_stream();
            }
            // The BDL is circular: without clearing it the controller keeps
            // looping whatever the last player wrote, which is heard as the
            // final second of audio repeating forever after exit.
            core::ptr::write_bytes(self.buffer as *mut u8, 0, BDLE_COUNT * BUFFER_BYTES);
            *self.pending.get() = 0;
            *self.buf_pos.get() = 0;
            *self.last_lpib.get() = 0;
        }
        self.lock.release();
    }

    fn ioctl(&self, cmd: u32, data: &mut [u8]) -> Result<(), FsError> {
        self.lock.acquire();
        let fmt = unsafe { self.format() };
        let old = *fmt;
        let result = audio_common::handle_ioctl(cmd, data, fmt);
        if result.is_ok()
            && (fmt.rate != old.rate || fmt.bits != old.bits || fmt.channels != old.channels)
        {
            unsafe {
                if *self.running() {
                    self.stop_stream();
                    *self.running() = false;
                }
                if self.reset_stream().is_ok() && self.apply_format().is_ok() {
                    self.start_stream();
                    *self.running() = true;
                } else {
                    kwarn!("hda: failed to apply new audio format");
                }
            }
        }
        self.lock.release();
        result.map_err(|_| FsError::Invalid)
    }
}

unsafe fn dma_region(pages: usize, supports_64bit: bool) -> Option<(u64, usize)> {
    let phys = alloc_dma_pages(pages)?;
    if phys % DMA_ALIGN != 0 {
        kwarn!("hda: misaligned DMA allocation at 0x{:x}", phys);
        return None;
    }
    if !supports_64bit && phys >> 32 != 0 {
        kwarn!("hda: DMA address above 4 GiB on a 32-bit-only controller");
        return None;
    }
    Some((phys, phys_to_virt(phys) as usize))
}

/// CORB/RIRB ring sizes: 256, 16 or 2 entries from the capability bits.
fn ring_size(cap: u8) -> (u8, usize) {
    if cap & SIZE_CAP_256 != 0 {
        (0b10, 256)
    } else if cap & SIZE_CAP_16 != 0 {
        (0b01, 16)
    } else {
        (0b00, 2)
    }
}

pub fn init() {
    let Some(pci) = audio_common::find_class(0x04, 0x03) else {
        return;
    };
    unsafe {
        let command = audio_common::pci_read32(pci.bus, pci.dev, pci.func, 0x04);
        // Enable I/O, MMIO and bus master; mask the PCI interrupt line since
        // this driver polls the rings and installs no ISR.
        audio_common::pci_write32(
            pci.bus,
            pci.dev,
            pci.func,
            0x04,
            command | 0x07 | (1 << 10),
        );

        let bar = audio_common::pci_read32(pci.bus, pci.dev, pci.func, 0x10);
        if bar & 1 != 0 {
            kwarn!("hda: BAR0 is I/O mapped");
            return;
        }
        let Some(mmio) = map_device_mmio((bar & 0xffff_f000) as u64, 0x2000) else {
            kwarn!("hda: cannot map MMIO BAR");
            return;
        };
        let io = Mmio { base: mmio as usize };
        let gcap = io.rd16(GCAP);
        let supports_64bit = gcap & GCAP_64OK != 0;

        // CRST is active low: clear to reset, set to run.
        io.wr32(GCTL, 0);
        let mut spins = 0;
        while io.rd32(GCTL) & GCTL_CRST != 0 && spins < TIMEOUT_SPINS {
            spins += 1;
            core::hint::spin_loop();
        }
        io.wr32(GCTL, GCTL_CRST);
        spins = 0;
        while io.rd32(GCTL) & GCTL_CRST == 0 && spins < TIMEOUT_SPINS {
            spins += 1;
            core::hint::spin_loop();
        }
        if io.rd32(GCTL) & GCTL_CRST == 0 {
            kwarn!("hda: controller did not leave reset");
            return;
        }

        let Some((corb_phys, _)) = dma_region(1, supports_64bit) else { return };
        let Some((rirb_phys, _)) = dma_region(1, supports_64bit) else { return };
        let Some((bdl_phys, _)) = dma_region(1, supports_64bit) else { return };
        let Some((buf_phys, buffer)) = dma_region(BDLE_COUNT, supports_64bit) else { return };
        core::ptr::write_bytes(buffer as *mut u8, 0, BDLE_COUNT * BUFFER_BYTES);

        let (corb_size, corb_entries) = ring_size(io.rd8(CORBSIZE));
        let (rirb_size, rirb_entries) = ring_size(io.rd8(RIRBSIZE));
        let corb = phys_to_virt(corb_phys) as *mut u32;
        let rirb = phys_to_virt(rirb_phys) as *mut u64;
        for i in 0..256 {
            core::ptr::write_volatile(corb.add(i), 0);
            core::ptr::write_volatile(rirb.add(i), 0);
        }

        io.wr32(CORBLBASE, corb_phys as u32);
        io.wr32(CORBUBASE, (corb_phys >> 32) as u32);
        io.wr8(CORBSIZE, (io.rd8(CORBSIZE) & 0xfc) | corb_size);
        // CORB read pointer reset: assert, verify, clear, verify.
        io.wr16(CORBRP, CORBRP_RST);
        spins = 0;
        while io.rd16(CORBRP) & CORBRP_RST == 0 && spins < 10_000 {
            spins += 1;
            core::hint::spin_loop();
        }
        io.wr16(CORBRP, 0);
        spins = 0;
        while io.rd16(CORBRP) & CORBRP_RST != 0 && spins < 10_000 {
            spins += 1;
            core::hint::spin_loop();
        }
        io.wr8(CORBWP, 0);
        io.wr8(CORBCTL, (io.rd8(CORBCTL) & !CORBCTL_DMA_ENABLE) | CORBCTL_DMA_ENABLE);

        io.wr32(RIRBLBASE, rirb_phys as u32);
        io.wr32(RIRBUBASE, (rirb_phys >> 32) as u32);
        io.wr8(RIRBSIZE, (io.rd8(RIRBSIZE) & 0xfc) | rirb_size);
        io.wr16(RIRBWP, 0x8000);
        io.wr16(RINTCNT, 1);
        io.wr8(RIRBCTL, (io.rd8(RIRBCTL) & 0xf8) | RIRBCTL_DMA_ENABLE | RIRBCTL_IRQ_ENABLE);
        // No interrupt handler is installed; all completion is polled.
        io.wr32(INTCTL, 0);

        let probe = Hda {
            io: Mmio { base: mmio as usize },
            corb_phys,
            rirb_phys,
            bdl_phys,
            buf_phys,
            buffer,
            corb_entries,
            rirb_entries,
            path: None,
            fmt: UnsafeCell::new(Format::default()),
            running: UnsafeCell::new(false),
            buf_pos: UnsafeCell::new(0),
            corb_wp: UnsafeCell::new(0),
            rirb_rp: UnsafeCell::new(0),
            pending: UnsafeCell::new(0),
            last_lpib: UnsafeCell::new(0),
            lock: Lock(AtomicBool::new(false)),
        };
        let paths = match probe.discover() {
            Ok(paths) => paths,
            Err(()) => {
                kwarn!("hda: codec discovery failed");
                return;
            }
        };
        let Some(path) = paths.into_iter().next() else {
            kwarn!("hda: no usable audio output path found");
            return;
        };
        kinfo!(
            "hda: output path cad {} pin {} dac {} rate {} bits {} ch {}",
            path.cad, path.widgets[0], path.converter, path.rate, path.bits, path.channels
        );
        unsafe { probe.configure_path(&path).ok() };

        let mut dev = probe;
        dev.path = Some(path);
        // Match the discovered path's native format as the starting format.
        unsafe {
            dev.format().rate = dev.path.as_ref().unwrap().rate;
            dev.format().bits = dev.path.as_ref().unwrap().bits;
            dev.format().channels = dev.path.as_ref().unwrap().channels;
        }

        let dev = Arc::new(dev);
        if driver_common::register_char_device("dsp", dev.clone()).is_err() {
            let _ = driver_common::register_char_device("dsp1", dev);
        }
    }
}
