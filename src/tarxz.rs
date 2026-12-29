use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;

use crate::lzma::XzWriter;

pub struct TarXzWriter {
    builder: tar::Builder<XzWriter<BufWriter<File>>>,
}

impl TarXzWriter {
    pub fn create(path: &Path, preset: u32) -> io::Result<Self> {
        let file = File::create(path)?;
        let xz = XzWriter::new(BufWriter::new(file), preset)?;
        Ok(Self {
            builder: tar::Builder::new(xz),
        })
    }

    pub fn add_bytes(&mut self, name: &str, data: &[u8]) -> io::Result<()> {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        header.set_mtime(0);
        header.set_uid(0);
        header.set_gid(0);
        self.builder.append_data(&mut header, name, data)
    }

    pub fn add_file(&mut self, name: &str, src: &Path) -> io::Result<()> {
        self.builder.append_path_with_name(src, name)
    }

    pub fn finish(self) -> io::Result<()> {
        let xz = self.builder.into_inner()?;
        let mut buffered = xz.finish()?;
        buffered.flush()?;
        let file = buffered
            .into_inner()
            .map_err(|e| io::Error::other(e.to_string()))?;
        file.sync_all()
    }
}
