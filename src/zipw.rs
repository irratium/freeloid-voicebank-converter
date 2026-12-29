use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::crc32::Crc32;
use crate::sha256::Sha256;

struct CentralEntry {
    name: Vec<u8>,
    flags: u16,
    crc: u32,
    size: u32,
    offset: u32,
}

pub struct ZipWriter {
    file: File,
    entries: Vec<CentralEntry>,
    finished: bool,
}

impl ZipWriter {
    pub fn create(path: &Path) -> io::Result<Self> {
        let file = File::create(path)?;
        Ok(Self {
            file,
            entries: Vec::new(),
            finished: false,
        })
    }

    fn start_entry(&mut self, name: &str) -> io::Result<(u64, Vec<u8>, u16)> {
        let name_bytes = name.replace('\\', "/").into_bytes();
        let flags: u16 = if name_bytes.iter().any(|&b| b >= 0x80) {
            0x0800
        } else {
            0
        };
        let offset = self.file.stream_position()?;
        if offset > u32::MAX as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "zip64 not supported: archive exceeds 4 GiB",
            ));
        }
        let mut h = Vec::with_capacity(30 + name_bytes.len());
        h.extend_from_slice(&0x04034b50u32.to_le_bytes());
        h.extend_from_slice(&20u16.to_le_bytes());
        h.extend_from_slice(&flags.to_le_bytes());
        h.extend_from_slice(&0u16.to_le_bytes()); // method: store
        h.extend_from_slice(&0u16.to_le_bytes()); // time
        h.extend_from_slice(&0x0021u16.to_le_bytes()); // date 1980-01-01
        h.extend_from_slice(&0u32.to_le_bytes()); // crc placeholder
        h.extend_from_slice(&0u32.to_le_bytes()); // comp size placeholder
        h.extend_from_slice(&0u32.to_le_bytes()); // uncomp size placeholder
        h.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        h.extend_from_slice(&0u16.to_le_bytes()); // extra len
        h.extend_from_slice(&name_bytes);
        self.file.write_all(&h)?;
        Ok((offset, name_bytes, flags))
    }

    fn finish_entry(
        &mut self,
        offset: u64,
        name: Vec<u8>,
        flags: u16,
        crc: u32,
        size: u64,
    ) -> io::Result<()> {
        if size > u32::MAX as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "zip64 not supported: file exceeds 4 GiB",
            ));
        }
        let end = self.file.stream_position()?;
        self.file.seek(SeekFrom::Start(offset + 14))?;
        self.file.write_all(&crc.to_le_bytes())?;
        self.file.write_all(&(size as u32).to_le_bytes())?;
        self.file.write_all(&(size as u32).to_le_bytes())?;
        self.file.seek(SeekFrom::Start(end))?;
        self.entries.push(CentralEntry {
            name,
            flags,
            crc,
            size: size as u32,
            offset: offset as u32,
        });
        Ok(())
    }

    pub fn add_bytes(&mut self, name: &str, data: &[u8]) -> io::Result<([u8; 32], u32)> {
        let (offset, name_bytes, flags) = self.start_entry(name)?;
        self.file.write_all(data)?;
        let mut crc = Crc32::new();
        crc.update(data);
        let crc = crc.finish();
        let mut sha = Sha256::new();
        sha.update(data);
        let sha = sha.finish();
        self.finish_entry(offset, name_bytes, flags, crc, data.len() as u64)?;
        Ok((sha, crc))
    }

    pub fn add_file(&mut self, name: &str, src: &Path) -> io::Result<(u64, [u8; 32], u32)> {
        let mut f = File::open(src)?;
        let len = f.metadata()?.len();
        let (offset, name_bytes, flags) = self.start_entry(name)?;
        let mut crc = Crc32::new();
        let mut sha = Sha256::new();
        let mut buf = vec![0u8; 1024 * 1024];
        let mut copied = 0u64;
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            self.file.write_all(&buf[..n])?;
            crc.update(&buf[..n]);
            sha.update(&buf[..n]);
            copied += n as u64;
        }
        if copied != len {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("file changed while archiving: {}", src.display()),
            ));
        }
        let crc = crc.finish();
        let sha = sha.finish();
        self.finish_entry(offset, name_bytes, flags, crc, len)?;
        Ok((len, sha, crc))
    }

    pub fn finish(mut self) -> io::Result<()> {
        let cd_start = self.file.stream_position()?;
        for e in &self.entries {
            let mut h = Vec::with_capacity(46 + e.name.len());
            h.extend_from_slice(&0x02014b50u32.to_le_bytes());
            h.extend_from_slice(&20u16.to_le_bytes()); // version made by
            h.extend_from_slice(&20u16.to_le_bytes()); // version needed
            h.extend_from_slice(&e.flags.to_le_bytes());
            h.extend_from_slice(&0u16.to_le_bytes()); // method store
            h.extend_from_slice(&0u16.to_le_bytes()); // time
            h.extend_from_slice(&0x0021u16.to_le_bytes()); // date
            h.extend_from_slice(&e.crc.to_le_bytes());
            h.extend_from_slice(&e.size.to_le_bytes());
            h.extend_from_slice(&e.size.to_le_bytes());
            h.extend_from_slice(&(e.name.len() as u16).to_le_bytes());
            h.extend_from_slice(&0u16.to_le_bytes()); // extra
            h.extend_from_slice(&0u16.to_le_bytes()); // comment
            h.extend_from_slice(&0u16.to_le_bytes()); // disk
            h.extend_from_slice(&0u16.to_le_bytes()); // internal attr
            h.extend_from_slice(&0u32.to_le_bytes()); // external attr
            h.extend_from_slice(&e.offset.to_le_bytes());
            h.extend_from_slice(&e.name);
            self.file.write_all(&h)?;
        }
        let cd_end = self.file.stream_position()?;
        let cd_size = cd_end - cd_start;
        if cd_end > u32::MAX as u64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "zip64 not supported: central directory beyond 4 GiB",
            ));
        }
        let mut eocd = Vec::with_capacity(22);
        eocd.extend_from_slice(&0x06054b50u32.to_le_bytes());
        eocd.extend_from_slice(&0u16.to_le_bytes());
        eocd.extend_from_slice(&0u16.to_le_bytes());
        eocd.extend_from_slice(&(self.entries.len() as u16).to_le_bytes());
        eocd.extend_from_slice(&(self.entries.len() as u16).to_le_bytes());
        eocd.extend_from_slice(&(cd_size as u32).to_le_bytes());
        eocd.extend_from_slice(&(cd_start as u32).to_le_bytes());
        eocd.extend_from_slice(&0u16.to_le_bytes());
        self.file.write_all(&eocd)?;
        self.file.flush()?;
        self.finished = true;
        Ok(())
    }
}

impl Drop for ZipWriter {
    fn drop(&mut self) {
        let _ = self.finished;
    }
}
