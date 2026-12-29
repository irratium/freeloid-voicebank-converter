use std::fs::{self, File};
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::crc32::Crc32;
use crate::filters::build_reader;

fn byte_at(b: &[u8], i: usize) -> u8 {
    if i < b.len() {
        b[i]
    } else {
        0
    }
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([
        byte_at(b, i),
        byte_at(b, i + 1),
        byte_at(b, i + 2),
        byte_at(b, i + 3),
    ])
}

fn u64_at(b: &[u8], i: usize) -> u64 {
    let mut a = [0u8; 8];
    for k in 0..8 {
        a[k] = byte_at(b, i + k);
    }
    u64::from_le_bytes(a)
}

fn read_int(b: &[u8], p: &mut usize) -> Result<u64, String> {
    let x = u32_at(b, *p);
    if (x & 1) == 0 {
        *p += 1;
        return Ok((x & 0xff) as u64 >> 1);
    }
    if (x & 3) == 1 {
        *p += 2;
        return Ok((x & 0xffff) as u64 >> 2);
    }
    if (x & 7) == 3 {
        *p += 3;
        return Ok((x & 0x00ff_ffff) as u64 >> 3);
    }
    if (x & 15) == 7 {
        *p += 4;
        return Ok((x & 0xffff_ffff) as u64 >> 4);
    }
    let y = u64_at(b, *p);
    if (x & 31) == 15 {
        *p += 5;
        return Ok((y & ((1u64 << 40) - 1)) >> 5);
    }
    if (x & 63) == 31 {
        *p += 6;
        return Ok((y & ((1u64 << 48) - 1)) >> 6);
    }
    if (x & 127) == 63 {
        *p += 7;
        return Ok((y & ((1u64 << 56) - 1)) >> 7);
    }
    if (x & 255) == 127 {
        *p += 8;
        return Ok(y >> 8);
    }
    *p += 1;
    let v = u64_at(b, *p);
    *p += 8;
    Ok(v)
}

fn read_cstr(b: &[u8], p: &mut usize) -> Result<String, String> {
    if *p > b.len() {
        return Err("cstr out of bounds".into());
    }
    let rel = b[*p..]
        .iter()
        .position(|&c| c == 0)
        .ok_or_else(|| "unterminated string in archive".to_string())?;
    let s = String::from_utf8_lossy(&b[*p..*p + rel]).into_owned();
    *p += rel + 1;
    Ok(s)
}

fn decompress_mem(method: &str, data: &[u8], expected: Option<u64>) -> Result<Vec<u8>, String> {
    let reader = build_reader(Box::new(Cursor::new(data.to_vec())), method)?;
    let mut out = Vec::new();
    let mut r = reader;
    r.read_to_end(&mut out)
        .map_err(|e| format!("decompress '{method}': {e}"))?;
    if let Some(sz) = expected {
        if out.len() as u64 != sz {
            return Err(format!(
                "decompress '{method}': size {} != expected {}",
                out.len(),
                sz
            ));
        }
    }
    Ok(out)
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct FaBlock {
    pub typ: u32,
    pub compressor: String,
    pub pos: u64,
    pub origsize: u64,
    pub compsize: u64,
    pub crc: u32,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct FaFile {
    pub path: String,
    pub size: u64,
    pub time: u32,
    pub isdir: bool,
    pub crc: u32,
}

#[derive(Debug, Clone)]
pub struct FaDataBlock {
    pub compressor: String,
    pub pos: u64,
    pub compsize: u64,
    pub start_file: usize,
    pub end_file: usize,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct FaDirBlock {
    pub pos: u64,
    pub files: Vec<FaFile>,
    pub data_blocks: Vec<FaDataBlock>,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct FaArchive {
    pub path: String,
    pub file_size: u64,
    pub comment: String,
    pub blocks: Vec<FaBlock>,
    pub dirs: Vec<FaDirBlock>,
}

fn parse_dir_block(data: &[u8], pos: u64) -> Result<FaDirBlock, String> {
    let mut p = 0usize;
    let nb = read_int(data, &mut p)? as usize;
    let mut num_files = Vec::with_capacity(nb);
    for _ in 0..nb {
        num_files.push(read_int(data, &mut p)? as usize);
    }
    let mut compressors = Vec::with_capacity(nb);
    for _ in 0..nb {
        compressors.push(read_cstr(data, &mut p)?);
    }
    let mut offsets = Vec::with_capacity(nb);
    for _ in 0..nb {
        offsets.push(read_int(data, &mut p)?);
    }
    let mut compsizes = Vec::with_capacity(nb);
    for _ in 0..nb {
        compsizes.push(read_int(data, &mut p)?);
    }
    let nd = read_int(data, &mut p)? as usize;
    let mut dirs = Vec::with_capacity(nd);
    for _ in 0..nd {
        dirs.push(read_cstr(data, &mut p)?);
    }
    let total: usize = num_files.iter().sum();
    let mut names = Vec::with_capacity(total);
    for _ in 0..total {
        names.push(read_cstr(data, &mut p)?);
    }
    let mut dir_nums = Vec::with_capacity(total);
    for _ in 0..total {
        dir_nums.push(read_int(data, &mut p)? as usize);
    }
    let mut sizes = Vec::with_capacity(total);
    for _ in 0..total {
        sizes.push(read_int(data, &mut p)?);
    }
    if p + 4 * total > data.len() {
        return Err("dir block time table out of range".into());
    }
    let mut times = Vec::with_capacity(total);
    for _ in 0..total {
        times.push(u32::from_le_bytes([
            data[p],
            data[p + 1],
            data[p + 2],
            data[p + 3],
        ]));
        p += 4;
    }
    if p + total > data.len() {
        return Err("dir block isdir table out of range".into());
    }
    let mut isdirs = Vec::with_capacity(total);
    for _ in 0..total {
        isdirs.push(data[p] != 0);
        p += 1;
    }
    if p + 4 * total > data.len() {
        return Err("dir block crc table out of range".into());
    }
    let mut crcs = Vec::with_capacity(total);
    for _ in 0..total {
        crcs.push(u32::from_le_bytes([
            data[p],
            data[p + 1],
            data[p + 2],
            data[p + 3],
        ]));
        p += 4;
    }
    let mut files = Vec::with_capacity(total);
    for i in 0..total {
        let dir = dirs.get(dir_nums[i]).map(|s| s.as_str()).unwrap_or("");
        let name = names[i].replace('\\', "/");
        let dirn = dir.replace('\\', "/");
        let path = if dirn.is_empty() {
            name
        } else if name.is_empty() {
            dirn
        } else {
            format!(
                "{}/{}",
                dirn.trim_end_matches('/'),
                name.trim_start_matches('/')
            )
        };
        files.push(FaFile {
            path,
            size: sizes[i],
            time: times[i],
            isdir: isdirs[i],
            crc: crcs[i],
        });
    }
    let mut data_blocks = Vec::with_capacity(nb);
    let mut start = 0usize;
    for i in 0..nb {
        let end = start + num_files[i];
        let bpos = pos
            .checked_sub(offsets[i])
            .ok_or_else(|| "data block position underflow".to_string())?;
        data_blocks.push(FaDataBlock {
            compressor: compressors[i].clone(),
            pos: bpos,
            compsize: compsizes[i],
            start_file: start,
            end_file: end,
        });
        start = end;
    }
    Ok(FaDirBlock {
        pos,
        files,
        data_blocks,
    })
}

impl FaArchive {
    pub fn open(path: &str) -> Result<Self, String> {
        let mut f = File::open(path).map_err(|e| format!("open {path}: {e}"))?;
        let file_size = f.metadata().map_err(|e| format!("stat {path}: {e}"))?.len();
        if file_size < 16 {
            return Err(format!("{path}: too small to be FreeArc archive"));
        }
        let tail_len = file_size.min(4096) as usize;
        let mut tail = vec![0u8; tail_len];
        f.seek(SeekFrom::Start(file_size - tail_len as u64))
            .map_err(|e| e.to_string())?;
        f.read_exact(&mut tail).map_err(|e| e.to_string())?;
        let sig_rel = tail
            .windows(4)
            .rposition(|w| w == b"ArC\x01")
            .ok_or_else(|| format!("{path}: not a FreeArc archive (no ArC footer)"))?;
        let desc_pos = file_size - tail_len as u64 + sig_rel as u64;
        let desc_len = file_size - desc_pos;
        if desc_len < 8 {
            return Err("footer descriptor too short".into());
        }
        let mut fdesc = vec![0u8; desc_len as usize];
        f.seek(SeekFrom::Start(desc_pos))
            .map_err(|e| e.to_string())?;
        f.read_exact(&mut fdesc).map_err(|e| e.to_string())?;
        let stored_desc_crc = u32::from_le_bytes(fdesc[fdesc.len() - 4..].try_into().unwrap());
        let desc_crc = crate::crc32::crc32(&fdesc[..fdesc.len() - 4]);
        if desc_crc != stored_desc_crc {
            return Err(format!(
                "footer descriptor CRC mismatch: {desc_crc:08x} != {stored_desc_crc:08x}"
            ));
        }
        let desc = &fdesc[..fdesc.len() - 4];
        let mut p = 4usize;
        let typ = read_int(desc, &mut p)? as u32;
        if typ != 4 {
            return Err(format!("unexpected footer block type {typ}"));
        }
        let compressor = read_cstr(desc, &mut p)?;
        let origsize = read_int(desc, &mut p)?;
        let compsize = read_int(desc, &mut p)?;
        if p + 4 > desc.len() {
            return Err("footer descriptor truncated".into());
        }
        let crc = u32::from_le_bytes(desc[p..p + 4].try_into().unwrap());
        let footer_data_pos = desc_pos
            .checked_sub(compsize)
            .ok_or_else(|| "footer position underflow".to_string())?;
        let mut comp = vec![0u8; compsize as usize];
        f.seek(SeekFrom::Start(footer_data_pos))
            .map_err(|e| e.to_string())?;
        f.read_exact(&mut comp).map_err(|e| e.to_string())?;
        let footer_data = decompress_mem(&compressor, &comp, Some(origsize))?;
        if crate::crc32::crc32(&footer_data) != crc {
            return Err("footer block CRC mismatch".into());
        }
        let mut q = 0usize;
        let nblocks = read_int(&footer_data, &mut q)? as usize;
        let mut blocks = Vec::with_capacity(nblocks);
        for _ in 0..nblocks {
            let btype = read_int(&footer_data, &mut q)? as u32;
            let bcomp = read_cstr(&footer_data, &mut q)?;
            let rel = read_int(&footer_data, &mut q)?;
            let b_orig = read_int(&footer_data, &mut q)?;
            let b_comp = read_int(&footer_data, &mut q)?;
            if q + 4 > footer_data.len() {
                return Err("control block descriptor truncated".into());
            }
            let bcrc = u32::from_le_bytes(footer_data[q..q + 4].try_into().unwrap());
            q += 4;
            let bpos = footer_data_pos
                .checked_sub(rel)
                .ok_or_else(|| "control block position underflow".to_string())?;
            blocks.push(FaBlock {
                typ: btype,
                compressor: bcomp,
                pos: bpos,
                origsize: b_orig,
                compsize: b_comp,
                crc: bcrc,
            });
        }
        let mut comment = String::new();
        if q < footer_data.len() {
            let locked = footer_data[q];
            q += 1;
            let _ = locked;
            if q < footer_data.len() {
                let cmtlen = read_int(&footer_data, &mut q)? as usize;
                q = q
                    .checked_add(cmtlen.saturating_mul(4))
                    .ok_or_else(|| "comment length overflow".to_string())?;
                if q < footer_data.len() {
                    let _rr = read_cstr(&footer_data, &mut q)?;
                }
                if q < footer_data.len() {
                    let clen = read_int(&footer_data, &mut q)? as usize;
                    let end = (q + clen).min(footer_data.len());
                    comment = String::from_utf8_lossy(&footer_data[q..end]).into_owned();
                }
            }
        }
        let mut dirs = Vec::new();
        for b in &blocks {
            if b.typ == 3 {
                let mut comp = vec![0u8; b.compsize as usize];
                f.seek(SeekFrom::Start(b.pos)).map_err(|e| e.to_string())?;
                f.read_exact(&mut comp).map_err(|e| e.to_string())?;
                let data = decompress_mem(&b.compressor, &comp, Some(b.origsize))?;
                if crate::crc32::crc32(&data) != b.crc {
                    return Err("directory block CRC mismatch".into());
                }
                dirs.push(parse_dir_block(&data, b.pos)?);
            }
        }
        Ok(Self {
            path: path.to_string(),
            file_size,
            comment,
            blocks,
            dirs,
        })
    }

    pub fn all_files(&self) -> Vec<&FaFile> {
        let mut v = Vec::new();
        for d in &self.dirs {
            for f in &d.files {
                if !f.isdir {
                    v.push(f);
                }
            }
        }
        v
    }

    pub fn extract_all<F: FnMut(&str, u64)>(
        &self,
        dest: &Path,
        mut on_file: F,
    ) -> Result<(), String> {
        fs::create_dir_all(dest).map_err(|e| format!("mkdir {}: {e}", dest.display()))?;
        for dir in &self.dirs {
            for f in &dir.files {
                if f.isdir {
                    let rel = sanitize_rel(&f.path)?;
                    fs::create_dir_all(dest.join(rel)).map_err(|e| e.to_string())?;
                }
            }
            for (bi, blk) in dir.data_blocks.iter().enumerate() {
                let has_data = dir.files[blk.start_file..blk.end_file]
                    .iter()
                    .any(|f| !f.isdir && f.size > 0);
                if !has_data {
                    for f in &dir.files[blk.start_file..blk.end_file] {
                        if !f.isdir && f.size == 0 {
                            let rel = sanitize_rel(&f.path)?;
                            let out = dest.join(rel);
                            if let Some(par) = out.parent() {
                                fs::create_dir_all(par).map_err(|e| e.to_string())?;
                            }
                            File::create(&out)
                                .map_err(|e| format!("create {}: {e}", out.display()))?;
                        }
                    }
                    continue;
                }
                let mut fh =
                    File::open(&self.path).map_err(|e| format!("open {}: {e}", self.path))?;
                fh.seek(SeekFrom::Start(blk.pos))
                    .map_err(|e| e.to_string())?;
                let take = fh.take(blk.compsize);
                let mut reader = build_reader(Box::new(take), &blk.compressor)
                    .map_err(|e| format!("dir block {bi}: {e}"))?;
                let mut buf = vec![0u8; 256 * 1024];
                for f in &dir.files[blk.start_file..blk.end_file] {
                    if f.isdir {
                        continue;
                    }
                    let rel = sanitize_rel(&f.path)?;
                    let out = dest.join(&rel);
                    if let Some(par) = out.parent() {
                        fs::create_dir_all(par).map_err(|e| e.to_string())?;
                    }
                    let mut of =
                        File::create(&out).map_err(|e| format!("create {}: {e}", out.display()))?;
                    let mut crc = Crc32::new();
                    let mut remaining = f.size;
                    while remaining > 0 {
                        let want = remaining.min(buf.len() as u64) as usize;
                        let n = reader
                            .read(&mut buf[..want])
                            .map_err(|e| format!("read {}: {e}", f.path))?;
                        if n == 0 {
                            return Err(format!(
                                "unexpected EOF extracting {} (remaining {remaining})",
                                f.path
                            ));
                        }
                        of.write_all(&buf[..n])
                            .map_err(|e| format!("write {}: {e}", out.display()))?;
                        crc.update(&buf[..n]);
                        remaining -= n as u64;
                    }
                    let got_crc = crc.finish();
                    if got_crc != f.crc {
                        return Err(format!(
                            "CRC mismatch for {}: {got_crc:08x} != {:08x}",
                            f.path, f.crc
                        ));
                    }
                    on_file(&f.path, f.size);
                }
            }
        }
        Ok(())
    }
}

fn sanitize_rel(path: &str) -> Result<PathBuf, String> {
    let mut out = PathBuf::new();
    for part in path.replace('\\', "/").split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err(format!("unsafe path in archive: {path}"));
        }
        out.push(part);
    }
    if out.as_os_str().is_empty() {
        return Err(format!("empty path in archive: {path}"));
    }
    Ok(out)
}
