use std::ffi::c_void;
use std::io::{self, Read, Write};
use std::ptr;

const LZMA_FILTER_LZMA1: u64 = 0x4000_0000_0000_0001;
const LZMA_VLI_UNKNOWN: u64 = u64::MAX;

#[repr(C)]
struct LzmaStream {
    next_in: *const u8,
    avail_in: usize,
    total_in: u64,
    next_out: *mut u8,
    avail_out: usize,
    total_out: u64,
    allocator: *const c_void,
    internal: *mut c_void,
    reserved_ptr1: *mut c_void,
    reserved_ptr2: *mut c_void,
    reserved_ptr3: *mut c_void,
    reserved_ptr4: *mut c_void,
    seek_pos: u64,
    reserved_int2: u64,
    reserved_int3: usize,
    reserved_int4: usize,
    reserved_enum1: i32,
    reserved_enum2: i32,
}

#[repr(C)]
struct LzmaFilter {
    id: u64,
    options: *mut c_void,
}

#[repr(C)]
struct LzmaOptionsLzma {
    dict_size: u32,
    preset_dict: *const u8,
    preset_dict_size: u32,
    lc: u32,
    lp: u32,
    pb: u32,
    mode: u32,
    nice_len: u32,
    mf: u32,
    depth: u32,
    ext_flags: u32,
    ext_size_low: u32,
    ext_size_high: u32,
    reserved_int4: u32,
    reserved_int5: u32,
    reserved_int6: u32,
    reserved_int7: u32,
    reserved_int8: u32,
    reserved_enum1: i32,
    reserved_enum2: i32,
    reserved_enum3: i32,
    reserved_enum4: i32,
    reserved_ptr1: *mut c_void,
    reserved_ptr2: *mut c_void,
}

#[link(name = "lzma")]
extern "C" {
    fn lzma_raw_decoder(strm: *mut LzmaStream, filters: *const LzmaFilter) -> i32;
    #[cfg(test)]
    fn lzma_stream_decoder(strm: *mut LzmaStream, memlimit: u64, flags: u32) -> i32;
    fn lzma_easy_encoder(strm: *mut LzmaStream, preset: u32, check: i32) -> i32;
    fn lzma_code(strm: *mut LzmaStream, action: i32) -> i32;
    fn lzma_end(strm: *mut LzmaStream);
}

#[derive(Clone, Copy, Debug)]
pub struct LzmaSpec {
    pub dict_size: u32,
    pub lc: u32,
    pub lp: u32,
    pub pb: u32,
}

pub fn parse_lzma_spec(method: &str) -> Result<LzmaSpec, String> {
    let mut spec = LzmaSpec {
        dict_size: 64 << 20,
        lc: 3,
        lp: 0,
        pb: 2,
    };
    let mut it = method.split(':');
    let head = it.next().unwrap_or("");
    if head != "lzma" {
        return Err(format!("not an lzma method: {method}"));
    }
    for tok in it {
        if tok.is_empty() {
            continue;
        }
        if let Some(v) = tok.strip_prefix("lc") {
            if let Ok(x) = v.parse::<u32>() {
                spec.lc = x;
                continue;
            }
        }
        if let Some(v) = tok.strip_prefix("lp") {
            if let Ok(x) = v.parse::<u32>() {
                spec.lp = x;
                continue;
            }
        }
        if let Some(v) = tok.strip_prefix("pb") {
            if let Ok(x) = v.parse::<u32>() {
                spec.pb = x;
                continue;
            }
        }
        if let Some(n) = parse_mem(tok) {
            spec.dict_size = n.min(u32::MAX as u64) as u32;
        }
    }
    Ok(spec)
}

fn parse_mem(s: &str) -> Option<u64> {
    let sl = s.to_ascii_lowercase();
    let (num, mult) = if let Some(x) = sl.strip_suffix("gb") {
        (x, 1u64 << 30)
    } else if let Some(x) = sl.strip_suffix("mb") {
        (x, 1u64 << 20)
    } else if let Some(x) = sl.strip_suffix("kb") {
        (x, 1u64 << 10)
    } else if let Some(x) = sl.strip_suffix("g") {
        (x, 1u64 << 30)
    } else if let Some(x) = sl.strip_suffix("m") {
        (x, 1u64 << 20)
    } else if let Some(x) = sl.strip_suffix("k") {
        (x, 1u64 << 10)
    } else if let Some(x) = sl.strip_suffix("b") {
        (x, 1)
    } else {
        return None;
    };
    if let Ok(v) = num.parse::<u64>() {
        return Some(v.saturating_mul(mult));
    }
    if let Ok(v) = num.parse::<f64>() {
        return Some((v * mult as f64) as u64);
    }
    None
}

pub struct LzmaRawReader<R: Read> {
    inner: R,
    strm: Box<LzmaStream>,
    opts: Box<LzmaOptionsLzma>,
    inbuf: Box<[u8]>,
    eof_in: bool,
    done: bool,
    initialized: bool,
}

impl<R: Read> LzmaRawReader<R> {
    pub fn new(inner: R, spec: LzmaSpec) -> io::Result<Self> {
        let mut opts = Box::new(LzmaOptionsLzma {
            dict_size: spec.dict_size.max(4096),
            preset_dict: ptr::null(),
            preset_dict_size: 0,
            lc: spec.lc,
            lp: spec.lp,
            pb: spec.pb,
            mode: 0,
            nice_len: 0,
            mf: 0,
            depth: 0,
            ext_flags: 0,
            ext_size_low: 0,
            ext_size_high: 0,
            reserved_int4: 0,
            reserved_int5: 0,
            reserved_int6: 0,
            reserved_int7: 0,
            reserved_int8: 0,
            reserved_enum1: 0,
            reserved_enum2: 0,
            reserved_enum3: 0,
            reserved_enum4: 0,
            reserved_ptr1: ptr::null_mut(),
            reserved_ptr2: ptr::null_mut(),
        });
        let mut strm = Box::new(unsafe { std::mem::zeroed::<LzmaStream>() });
        let filters = [
            LzmaFilter {
                id: LZMA_FILTER_LZMA1,
                options: (&mut *opts as *mut LzmaOptionsLzma) as *mut c_void,
            },
            LzmaFilter {
                id: LZMA_VLI_UNKNOWN,
                options: ptr::null_mut(),
            },
        ];
        let ret = unsafe { lzma_raw_decoder(&mut *strm, filters.as_ptr()) };
        if ret != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("lzma_raw_decoder failed: {ret}"),
            ));
        }
        Ok(Self {
            inner,
            strm,
            opts,
            inbuf: vec![0u8; 256 * 1024].into_boxed_slice(),
            eof_in: false,
            done: false,
            initialized: true,
        })
    }
}

impl<R: Read> Read for LzmaRawReader<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.done || out.is_empty() {
            return Ok(0);
        }
        loop {
            if self.strm.avail_in == 0 && !self.eof_in {
                let n = self.inner.read(&mut self.inbuf)?;
                if n == 0 {
                    self.eof_in = true;
                } else {
                    self.strm.next_in = self.inbuf.as_ptr();
                    self.strm.avail_in = n;
                }
            }
            self.strm.next_out = out.as_mut_ptr();
            self.strm.avail_out = out.len();
            let action = if self.eof_in { 3 } else { 0 }; // LZMA_FINISH = 3, LZMA_RUN = 0
            let ret = unsafe { lzma_code(&mut *self.strm, action) };
            let produced = out.len() - self.strm.avail_out;
            if ret == 0 {
                if produced > 0 {
                    return Ok(produced);
                }
                if self.eof_in && self.strm.avail_in == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "truncated lzma stream",
                    ));
                }
                continue;
            } else if ret == 1 {
                self.done = true;
                return Ok(produced);
            } else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("lzma decode error {ret}"),
                ));
            }
        }
    }
}

impl<R: Read> Drop for LzmaRawReader<R> {
    fn drop(&mut self) {
        if self.initialized {
            unsafe {
                lzma_end(&mut *self.strm);
            }
        }
        let _ = &self.opts;
    }
}

const LZMA_RUN: i32 = 0;
const LZMA_FINISH: i32 = 3;
const LZMA_STREAM_END: i32 = 1;
const LZMA_CHECK_CRC64: i32 = 4;

#[cfg(test)]
pub struct XzReader<R: Read> {
    inner: R,
    strm: Box<LzmaStream>,
    inbuf: Box<[u8]>,
    eof_in: bool,
    done: bool,
    initialized: bool,
}

#[cfg(test)]
impl<R: Read> XzReader<R> {
    pub fn new(inner: R) -> io::Result<Self> {
        let mut strm = Box::new(unsafe { std::mem::zeroed::<LzmaStream>() });
        let ret = unsafe { lzma_stream_decoder(&mut *strm, u64::MAX, 0) };
        if ret != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("lzma_stream_decoder failed: {ret}"),
            ));
        }
        Ok(Self {
            inner,
            strm,
            inbuf: vec![0u8; 256 * 1024].into_boxed_slice(),
            eof_in: false,
            done: false,
            initialized: true,
        })
    }
}

#[cfg(test)]
impl<R: Read> Read for XzReader<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.done || out.is_empty() {
            return Ok(0);
        }
        loop {
            if self.strm.avail_in == 0 && !self.eof_in {
                let n = self.inner.read(&mut self.inbuf)?;
                if n == 0 {
                    self.eof_in = true;
                } else {
                    self.strm.next_in = self.inbuf.as_ptr();
                    self.strm.avail_in = n;
                }
            }
            self.strm.next_out = out.as_mut_ptr();
            self.strm.avail_out = out.len();
            let action = if self.eof_in { LZMA_FINISH } else { LZMA_RUN };
            let ret = unsafe { lzma_code(&mut *self.strm, action) };
            let produced = out.len() - self.strm.avail_out;
            if ret == 0 {
                if produced > 0 {
                    return Ok(produced);
                }
                if self.eof_in && self.strm.avail_in == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "truncated xz stream",
                    ));
                }
                continue;
            } else if ret == LZMA_STREAM_END {
                self.done = true;
                return Ok(produced);
            } else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("xz decode error {ret}"),
                ));
            }
        }
    }
}

#[cfg(test)]
impl<R: Read> Drop for XzReader<R> {
    fn drop(&mut self) {
        if self.initialized {
            unsafe {
                lzma_end(&mut *self.strm);
            }
        }
    }
}

pub struct XzWriter<W: Write> {
    inner: Option<W>,
    strm: Box<LzmaStream>,
    out: Vec<u8>,
    ended: bool,
}

impl<W: Write> XzWriter<W> {
    pub fn new(inner: W, preset: u32) -> io::Result<Self> {
        let mut strm = Box::new(unsafe { std::mem::zeroed::<LzmaStream>() });
        let ret = unsafe { lzma_easy_encoder(&mut *strm, preset, LZMA_CHECK_CRC64) };
        if ret != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("lzma_easy_encoder failed: {ret}"),
            ));
        }
        Ok(Self {
            inner: Some(inner),
            strm,
            out: vec![0u8; 256 * 1024],
            ended: false,
        })
    }

    pub fn finish(mut self) -> io::Result<W> {
        loop {
            self.strm.next_in = ptr::null();
            self.strm.avail_in = 0;
            self.strm.next_out = self.out.as_mut_ptr();
            self.strm.avail_out = self.out.len();
            let ret = unsafe { lzma_code(&mut *self.strm, LZMA_FINISH) };
            let produced = self.out.len() - self.strm.avail_out;
            if produced > 0 {
                self.inner
                    .as_mut()
                    .expect("xz writer closed")
                    .write_all(&self.out[..produced])?;
            }
            if ret == LZMA_STREAM_END {
                break;
            }
            if ret != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("xz encode error {ret}"),
                ));
            }
        }
        self.ended = true;
        unsafe {
            lzma_end(&mut *self.strm);
        }
        let mut inner = self.inner.take().expect("xz writer closed");
        inner.flush()?;
        Ok(inner)
    }
}

impl<W: Write> Write for XzWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.ended || self.inner.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "xz writer is finished",
            ));
        }
        if buf.is_empty() {
            return Ok(0);
        }
        self.strm.next_in = buf.as_ptr();
        self.strm.avail_in = buf.len();
        while self.strm.avail_in > 0 {
            self.strm.next_out = self.out.as_mut_ptr();
            self.strm.avail_out = self.out.len();
            let ret = unsafe { lzma_code(&mut *self.strm, LZMA_RUN) };
            let produced = self.out.len() - self.strm.avail_out;
            if produced > 0 {
                self.inner
                    .as_mut()
                    .expect("xz writer closed")
                    .write_all(&self.out[..produced])?;
            }
            if ret != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("xz encode error {ret}"),
                ));
            }
            if produced == 0 && self.strm.avail_in > 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "xz encoder made no progress",
                ));
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Some(inner) = self.inner.as_mut() {
            inner.flush()
        } else {
            Ok(())
        }
    }
}

impl<W: Write> Drop for XzWriter<W> {
    fn drop(&mut self) {
        if !self.ended {
            unsafe {
                lzma_end(&mut *self.strm);
            }
        }
    }
}
