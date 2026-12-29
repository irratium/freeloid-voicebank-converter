use std::io::{self, Read};

use crate::lzma::{parse_lzma_spec, LzmaRawReader};

fn read_exact_or_eof(r: &mut dyn Read, buf: &mut [u8]) -> io::Result<bool> {
    let mut off = 0usize;
    while off < buf.len() {
        let n = r.read(&mut buf[off..])?;
        if n == 0 {
            if off == 0 {
                return Ok(false);
            }
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "unexpected EOF",
            ));
        }
        off += n;
    }
    Ok(true)
}

pub struct DeltaReader {
    inner: Box<dyn Read>,
    out: Vec<u8>,
    pos: usize,
    eof: bool,
}

impl DeltaReader {
    pub fn new(inner: Box<dyn Read>) -> Self {
        Self {
            inner,
            out: Vec::new(),
            pos: 0,
            eof: false,
        }
    }

    fn refill(&mut self) -> io::Result<bool> {
        loop {
            let mut hdr = [0u8; 8];
            if !read_exact_or_eof(&mut *self.inner, &mut hdr)? {
                self.eof = true;
                return Ok(false);
            }
            let data_size = i32::from_le_bytes(hdr[0..4].try_into().unwrap());
            let table_size = i32::from_le_bytes(hdr[4..8].try_into().unwrap());
            if data_size < 0 || table_size < 0 || table_size % 4 != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "bad delta block sizes",
                ));
            }
            let table_size = table_size as usize;
            let data_size = data_size as usize;
            let mut tables = vec![0u8; table_size * 3];
            self.inner.read_exact(&mut tables)?;
            let mut data = vec![0u8; data_size];
            self.inner.read_exact(&mut data)?;
            let n = table_size / 4;
            let tskip = &tables[0..table_size];
            let ttype = &tables[table_size..2 * table_size];
            let trows = &tables[2 * table_size..3 * table_size];
            let mut p = 0usize;
            for ei in 0..n {
                let skip = i32::from_le_bytes(tskip[4 * ei..4 * ei + 4].try_into().unwrap());
                let typ = i32::from_le_bytes(ttype[4 * ei..4 * ei + 4].try_into().unwrap()) as u32;
                let rows = i32::from_le_bytes(trows[4 * ei..4 * ei + 4].try_into().unwrap());
                if skip < 0 || rows < 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "bad delta table",
                    ));
                }
                let skip = skip as usize;
                let rows = rows as usize;
                let mut immutable = Vec::new();
                let mut dodiff = Vec::new();
                let mut t = typ;
                while t > 1 {
                    let imm = (t & 1) != 0;
                    immutable.push(imm);
                    dodiff.push(!imm);
                    t >>= 1;
                }
                let elem_n = immutable.len();
                p = p.checked_add(skip).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "delta skip overflow")
                })?;
                let nbytes = elem_n.checked_mul(rows).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "delta table overflow")
                })?;
                if p + nbytes > data.len() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "delta table out of range",
                    ));
                }
                let immc = immutable.iter().filter(|&&b| b).count();
                if immc > 0 && immc < elem_n && rows > 0 {
                    let tmp = data[p..p + nbytes].to_vec();
                    let mut q = 0usize;
                    let mut q1 = immc * rows;
                    for r in 0..rows {
                        for k in 0..elem_n {
                            let b = if immutable[k] {
                                let v = tmp[q];
                                q += 1;
                                v
                            } else {
                                let v = tmp[q1];
                                q1 += 1;
                                v
                            };
                            data[p + r * elem_n + k] = b;
                        }
                    }
                }
                for r in 1..rows {
                    let cur = p + r * elem_n;
                    let prev = cur - elem_n;
                    let mut carry: i32 = 0;
                    for k in 0..elem_n {
                        if dodiff[k] {
                            let s = data[cur + k] as i32 + data[prev + k] as i32 + carry;
                            data[cur + k] = (s & 0xff) as u8;
                            carry = s >> 8;
                        } else {
                            carry = 0;
                        }
                    }
                }
                p += nbytes;
            }
            self.out = data;
            self.pos = 0;
            if !self.out.is_empty() {
                return Ok(true);
            }
        }
    }
}

impl Read for DeltaReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.eof {
            return Ok(0);
        }
        if self.pos >= self.out.len() {
            match self.refill()? {
                true => {}
                false => return Ok(0),
            }
        }
        let n = (self.out.len() - self.pos).min(buf.len());
        buf[..n].copy_from_slice(&self.out[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

pub struct DictReader {
    inner: Box<dyn Read>,
    out: Vec<u8>,
    pos: usize,
    eof: bool,
}

impl DictReader {
    pub fn new(inner: Box<dyn Read>) -> Self {
        Self {
            inner,
            out: Vec::new(),
            pos: 0,
            eof: false,
        }
    }

    fn refill(&mut self) -> io::Result<bool> {
        loop {
            let mut nb = [0u8; 4];
            if !read_exact_or_eof(&mut *self.inner, &mut nb)? {
                self.eof = true;
                return Ok(false);
            }
            let n = i32::from_le_bytes(nb);
            if n < 0 {
                let len = (-(n as i64)) as usize;
                let mut raw = vec![0u8; len];
                self.inner.read_exact(&mut raw)?;
                self.out = raw;
            } else {
                let mut comp = vec![0u8; n as usize];
                self.inner.read_exact(&mut comp)?;
                self.out = dict_decode(&comp)?;
            }
            self.pos = 0;
            if !self.out.is_empty() {
                return Ok(true);
            }
        }
    }
}

impl Read for DictReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.eof {
            return Ok(0);
        }
        if self.pos >= self.out.len() {
            match self.refill()? {
                true => {}
                false => return Ok(0),
            }
        }
        let n = (self.out.len() - self.pos).min(buf.len());
        buf[..n].copy_from_slice(&self.out[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

fn dict_decode(inp: &[u8]) -> io::Result<Vec<u8>> {
    let mut p = 0usize;
    let get_byte = |p: &mut usize| -> io::Result<u8> {
        if *p >= inp.len() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "dict stream truncated",
            ));
        }
        let v = inp[*p];
        *p += 1;
        Ok(v)
    };
    const USE_DICT2: usize = 1;
    let mut dict1: Vec<Option<Vec<u8>>> = vec![None; 256];
    let mut len1 = [0usize; 256];
    for i in 0..256 {
        len1[i] = get_byte(&mut p)? as usize;
        if len1[i] != USE_DICT2 {
            let mut w = Vec::with_capacity(len1[i]);
            for _ in 0..len1[i] {
                w.push(get_byte(&mut p)?);
            }
            dict1[i] = Some(w);
        }
    }
    let mut len2 = vec![0usize; 256 * 256];
    for i in 0..256 {
        if len1[i] == USE_DICT2 {
            for j in 0..256 {
                len2[i * 256 + j] = get_byte(&mut p)? as usize;
            }
        }
    }
    let mut dict2: Vec<Option<Vec<u8>>> = vec![None; 256 * 256];
    let word_sep = get_byte(&mut p)?;
    let mut prev: Option<Vec<u8>> = None;
    for i in 0..256 {
        if len1[i] == USE_DICT2 {
            for j in 0..256 {
                let pre_len = len2[i * 256 + j];
                let mut w = Vec::new();
                if pre_len > 0 {
                    let pv = prev.as_ref().ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidData,
                            "dict prefix without previous word",
                        )
                    })?;
                    if pre_len > pv.len() {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "dict prefix out of range",
                        ));
                    }
                    w.extend_from_slice(&pv[..pre_len]);
                }
                loop {
                    let c = get_byte(&mut p)?;
                    if c == word_sep {
                        break;
                    }
                    w.push(c);
                }
                prev = Some(w.clone());
                dict2[i * 256 + j] = Some(w);
            }
        }
    }
    let prefix = get_byte(&mut p)? as usize;
    len1[prefix] = USE_DICT2;
    for j in 0..256 {
        dict2[prefix * 256 + j] = Some(vec![j as u8]);
    }
    let mut out = Vec::new();
    while p < inp.len() {
        let c = get_byte(&mut p)? as usize;
        if len1[c] == 0 {
            out.push(c as u8);
        } else if len1[c] == USE_DICT2 {
            let c2 = get_byte(&mut p)? as usize;
            let w = dict2[c * 256 + c2]
                .as_ref()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing dict2 word"))?;
            out.extend_from_slice(w);
        } else {
            let w = dict1[c]
                .as_ref()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing dict1 word"))?;
            out.extend_from_slice(w);
        }
    }
    Ok(out)
}

pub struct BcjReader {
    inner: Box<dyn Read>,
    read_buf: Vec<u8>,
    carry: Vec<u8>,
    out: Vec<u8>,
    pos: usize,
    eof: bool,
    processed_size: u32,
    prev_mask_mix: u32,
}

impl BcjReader {
    const CHUNK: usize = 1 << 20;
    pub fn new(inner: Box<dyn Read>) -> Self {
        Self {
            inner,
            read_buf: vec![0u8; Self::CHUNK],
            carry: Vec::new(),
            out: Vec::new(),
            pos: 0,
            eof: false,
            processed_size: 0,
            prev_mask_mix: 0,
        }
    }

    fn refill(&mut self) -> io::Result<bool> {
        loop {
            let capacity = Self::CHUNK.saturating_sub(self.carry.len()).max(1);
            if self.read_buf.len() < capacity {
                self.read_buf.resize(capacity, 0);
            }
            let n = self.inner.read(&mut self.read_buf[..capacity])?;
            let mut data = std::mem::take(&mut self.carry);
            data.extend_from_slice(&self.read_buf[..n]);
            if data.is_empty() {
                self.eof = true;
                return Ok(false);
            }
            if data.len() <= 5 {
                if n == 0 {
                    self.eof = true;
                }
                self.out = data;
                self.pos = 0;
                return Ok(true);
            }
            let out_size = x86_convert(
                &mut data,
                self.processed_size,
                &mut self.prev_mask_mix,
                false,
            );
            self.processed_size = self.processed_size.wrapping_add(out_size as u32);
            self.carry = data[out_size..].to_vec();
            if out_size > 0 {
                data.truncate(out_size);
                self.out = data;
                self.pos = 0;
                return Ok(true);
            }
            if n == 0 {
                if self.carry.is_empty() {
                    self.eof = true;
                    return Ok(false);
                }
                self.out = std::mem::take(&mut self.carry);
                self.pos = 0;
                return Ok(true);
            }
        }
    }
}

impl Read for BcjReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.eof {
            return Ok(0);
        }
        if self.pos >= self.out.len() {
            match self.refill()? {
                true => {}
                false => return Ok(0),
            }
        }
        let n = (self.out.len() - self.pos).min(buf.len());
        buf[..n].copy_from_slice(&self.out[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

const MASK_ALLOWED: [u8; 8] = [1, 1, 1, 0, 1, 0, 0, 0];
const MASK_BITNUM: [u8; 8] = [0, 1, 2, 2, 3, 3, 3, 3];

#[inline]
fn test86(b: u8) -> bool {
    b == 0 || b == 0xff
}

pub fn x86_convert(
    data: &mut [u8],
    now_pos: u32,
    prev_mask_mix: &mut u32,
    encoding: bool,
) -> usize {
    let end_pos = data.len();
    if end_pos < 5 {
        return 0;
    }
    let now_pos = now_pos.wrapping_add(5);
    let mut buffer_pos = 0usize;
    let mut prev_pos_t: usize = usize::MAX;
    let mut prev_mask = *prev_mask_mix & 0x7;
    loop {
        let limit = end_pos - 4;
        let mut p = buffer_pos;
        while p < limit && (data[p] & 0xfe) != 0xe8 {
            p += 1;
        }
        buffer_pos = p;
        if p >= limit {
            break;
        }
        prev_pos_t = buffer_pos.wrapping_sub(prev_pos_t);
        if prev_pos_t > 3 {
            prev_mask = 0;
        } else {
            prev_mask = (prev_mask << (prev_pos_t - 1)) & 7;
            if prev_mask != 0 {
                let b = data[p + 4 - MASK_BITNUM[prev_mask as usize] as usize];
                if MASK_ALLOWED[prev_mask as usize] == 0 || test86(b) {
                    prev_pos_t = buffer_pos;
                    prev_mask = ((prev_mask << 1) & 7) | 1;
                    buffer_pos += 1;
                    continue;
                }
            }
        }
        prev_pos_t = buffer_pos;
        if test86(data[p + 4]) {
            let mut src = ((data[p + 4] as u32) << 24)
                | ((data[p + 3] as u32) << 16)
                | ((data[p + 2] as u32) << 8)
                | (data[p + 1] as u32);
            let mut dest;
            loop {
                let pos = now_pos.wrapping_add(buffer_pos as u32);
                dest = if encoding {
                    pos.wrapping_add(src)
                } else {
                    src.wrapping_sub(pos)
                };
                if prev_mask == 0 {
                    break;
                }
                let index = MASK_BITNUM[prev_mask as usize] as u32 * 8;
                let b = (dest >> (24 - index)) as u8;
                if !test86(b) {
                    break;
                }
                src = dest ^ ((1u32 << (32 - index)).wrapping_sub(1));
            }
            let bit = (dest >> 24) & 1;
            data[p + 4] = (!bit.wrapping_sub(1)) as u8;
            data[p + 3] = (dest >> 16) as u8;
            data[p + 2] = (dest >> 8) as u8;
            data[p + 1] = dest as u8;
            buffer_pos += 5;
        } else {
            prev_mask = ((prev_mask << 1) & 7) | 1;
            buffer_pos += 1;
        }
    }
    let tail = buffer_pos.wrapping_sub(prev_pos_t);
    *prev_mask_mix = if tail > 3 {
        0
    } else {
        (prev_mask << (tail - 1)) & 7
    };
    buffer_pos
}

pub fn build_reader(mut inner: Box<dyn Read>, method: &str) -> Result<Box<dyn Read>, String> {
    let tokens: Vec<&str> = method
        .split('+')
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    for tok in tokens.iter().rev() {
        let name = tok.split(':').next().unwrap_or("").to_ascii_lowercase();
        match name.as_str() {
            "lzma" => {
                let spec = parse_lzma_spec(tok)?;
                inner = Box::new(
                    LzmaRawReader::new(inner, spec).map_err(|e| format!("lzma init {tok}: {e}"))?,
                );
            }
            "dict" => inner = Box::new(DictReader::new(inner)),
            "delta" => inner = Box::new(DeltaReader::new(inner)),
            "exe" => inner = Box::new(BcjReader::new(inner)),
            "storing" | "store" | "copy" | "tempfile" => {}
            other => {
                return Err(format!(
                    "unsupported FreeArc compression method '{other}' in '{method}'"
                ))
            }
        }
    }
    Ok(inner)
}
