use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, ensure, Context, Result};
use zip::write::SimpleFileOptions;

const IS_CAB_MAGIC: &[u8; 4] = b"ISc(";
const FILE_INVALID: u16 = 0x8;
const FILE_COMPRESSED: u16 = 0x4;
const FILE_OBFUSCATED: u16 = 0x2;
const FILE_SPLIT: u16 = 0x1;

pub fn usage() -> &'static str {
    r#"usage: voicebank-installer-converter v7 [OPTIONS] <voicebank-installer(.exe|.zip)> <output.zip>

options:
  --vtmg PATH      VOCALOID7.vtmg timing model (not bundled; required)
  --folder NAME    top-level folder inside the ZIP (default: voicebank folder)
  --list           list the voicebank files without writing a ZIP
  -h, --help       show this help
"#
}

struct Args {
    input: PathBuf,
    output: Option<PathBuf>,
    vtmg: Option<PathBuf>,
    folder: Option<String>,
    list: bool,
}

fn parse_args(args: &[String]) -> Result<Option<Args>> {
    let mut positional = Vec::new();
    let mut vtmg = std::env::var_os("VOCALOID7_VTMG").map(PathBuf::from);
    let mut folder = None;
    let mut list = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let text = arg.as_str();
        match text {
            "-h" | "--help" => {
                print!("{}", usage());
                return Ok(None);
            }
            "--vtmg" => {
                vtmg = Some(PathBuf::from(
                    iter.next().ok_or_else(|| anyhow!("--vtmg needs a path"))?,
                ));
            }
            "--folder" => {
                folder = Some(
                    iter.next()
                        .ok_or_else(|| anyhow!("--folder needs a name"))?
                        .clone(),
                );
            }
            "--list" => list = true,
            _ if text.starts_with('-') => bail!("unknown option {text}"),
            _ => positional.push(PathBuf::from(arg)),
        }
    }
    let expected = if list { 1 } else { 2 };
    if positional.len() != expected {
        bail!("expected {expected} positional argument(s)\n\n{}", usage());
    }
    Ok(Some(Args {
        input: positional.remove(0),
        output: positional.pop(),
        vtmg,
        folder,
        list,
    }))
}

pub fn run(args: &[String]) -> Result<()> {
    let Some(args) = parse_args(args)? else {
        return Ok(());
    };
    let raw =
        fs::read(&args.input).with_context(|| format!("cannot read {}", args.input.display()))?;
    let (installer, inner_name) = unwrap_installer(raw)?;
    let archive = InstallShield::parse(&installer)?;
    let voice = archive.find_voicebank()?;
    print_report(&archive, &voice, inner_name.as_deref());

    if args.list {
        for file in &voice.files {
            println!("{:>10}  {}", file.entry.expanded_size, file.zip_path);
        }
        return Ok(());
    }

    let folder = args.folder.unwrap_or_else(|| voice.folder.clone());
    let folder = folder.replace('\\', "/").trim_matches('/').to_owned();
    ensure!(!folder.is_empty(), "empty output folder name");
    let output = args.output.expect("checked by parser");

    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for file in &voice.files {
        // The installer banner is not part of the voicebank.
        if file.zip_path.eq_ignore_ascii_case("setup.bmp") {
            continue;
        }
        let mut bytes = archive.read_file(&file.entry)?;
        if file.zip_path.ends_with(".vmanifest") {
            bytes = rewrite_manifest(&bytes);
        }
        files.insert(file.zip_path.clone(), bytes);
    }
    ensure!(
        files.keys().any(|name| name.ends_with(".vmanifest")),
        "voicebank contains no manifest"
    );

    let vtmg_path = resolve_vtmg(args.vtmg.as_deref(), &args.input)?;
    let timing_bytes = fs::read(&vtmg_path)
        .with_context(|| format!("cannot read timing model {}", vtmg_path.display()))?;
    files.insert("VOCALOID7.vtmg".to_owned(), timing_bytes);

    let meta = VoiceMeta::from_files(&files);
    let character_txt = format!("name={}\n", meta.display_name);
    files
        .entry("character.txt".into())
        .or_insert(character_txt.into_bytes());
    let portrait = if files.contains_key("overlay.png") {
        "overlay.png"
    } else if files.contains_key("standing.png") {
        "standing.png"
    } else {
        "icon.png"
    };
    let image = if files.contains_key("icon.png") {
        "icon.png"
    } else {
        portrait
    };
    let character_yaml = format!(
        "name: {}\nsinger_type: v7\ntext_file_encoding: utf-8\nversion: '1'\nimage: {}\nportrait: {}\n",
        meta.display_name, image, portrait
    );
    files
        .entry("character.yaml".into())
        .or_insert(character_yaml.into_bytes());

    // Place the canonical manifest metadata alongside the original files.
    let manifest_files: Vec<String> = files
        .keys()
        .filter(|name| name.ends_with(".vmanifest"))
        .cloned()
        .collect();
    let primary_manifest = manifest_files
        .first()
        .cloned()
        .ok_or_else(|| anyhow!("no manifest"))?;
    let _ = primary_manifest;

    if let Some(parent) = output.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .with_context(|| format!("cannot create {}", parent.display()))?;
        }
    }
    let temp = output.with_extension("zip.tmp");
    {
        let file =
            File::create(&temp).with_context(|| format!("cannot create {}", temp.display()))?;
        let mut zip = zip::ZipWriter::new(file);
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, bytes) in &files {
            zip.start_file(format!("{folder}/{name}"), options)?;
            zip.write_all(bytes)?;
        }
        zip.finish()?;
    }
    fs::rename(&temp, &output).with_context(|| format!("cannot write {}", output.display()))?;
    let size: usize = files.values().map(Vec::len).sum();
    println!(
        "wrote {} ({} files, {:.2} MiB uncompressed)",
        output.display(),
        files.len(),
        size as f64 / (1024.0 * 1024.0)
    );
    Ok(())
}

fn unwrap_installer(bytes: Vec<u8>) -> Result<(Vec<u8>, Option<String>)> {
    if !bytes.starts_with(b"PK\x03\x04") {
        return Ok((bytes, None));
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(&bytes)).context("invalid ZIP input")?;
    let mut candidates = Vec::new();
    for index in 0..archive.len() {
        let entry = archive.by_index(index)?;
        let name = entry.name().to_owned();
        if name.to_ascii_lowercase().ends_with(".exe") {
            candidates.push((entry.size(), index, name));
        }
    }
    candidates
        .sort_by_key(|(size, _, name)| (name.to_ascii_lowercase().contains("installer"), *size));
    let (_, index, name) = candidates
        .pop()
        .ok_or_else(|| anyhow!("ZIP contains no installer .exe"))?;
    let mut entry = archive.by_index(index)?;
    let mut out = Vec::with_capacity(entry.size() as usize);
    entry.read_to_end(&mut out)?;
    Ok((out, Some(name)))
}

fn resolve_vtmg(cli: Option<&Path>, input: &Path) -> Result<PathBuf> {
    if let Some(path) = cli {
        ensure!(path.is_file(), "timing model not found: {}", path.display());
        return Ok(path.to_path_buf());
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(parent) = input.parent() {
        candidates.push(parent.join("VOCALOID7.vtmg"));
    }
    candidates.push(PathBuf::from("VOCALOID7.vtmg"));
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("VOCALOID7.vtmg"));
    }
    if let Some(path) = candidates.into_iter().find(|path| path.is_file()) {
        return Ok(path);
    }
    bail!(
        "VOCALOID7.vtmg is not bundled. Obtain it separately and pass --vtmg <path>, \
         set VOCALOID7_VTMG, or place VOCALOID7.vtmg next to the installer."
    )
}

fn rewrite_manifest(bytes: &[u8]) -> Vec<u8> {
    let needle = b"TModelName=\"";
    let mut out = Vec::with_capacity(bytes.len() + 16);
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i..].starts_with(needle) {
            out.extend_from_slice(needle);
            let value_start = i + needle.len();
            let mut end = value_start;
            while end < bytes.len()
                && bytes[end] != b'"'
                && bytes[end] != b'\n'
                && bytes[end] != b'\r'
            {
                end += 1;
            }
            out.extend_from_slice(b"VOCALOID7");
            i = end;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

struct VoiceMeta {
    display_name: String,
}

impl VoiceMeta {
    fn from_files(files: &BTreeMap<String, Vec<u8>>) -> Self {
        let mut bank_name = None;
        let mut version = None;
        for (name, bytes) in files {
            if name.ends_with(".vmanifest") {
                let text = String::from_utf8_lossy(bytes);
                for line in text.lines() {
                    let line = line.trim();
                    if let Some(value) = line.strip_prefix("BankName=\"") {
                        bank_name = value.strip_suffix('"').map(str::to_owned);
                    } else if let Some(value) = line.strip_prefix("Version=\"") {
                        version = value.strip_suffix('"').map(str::to_owned);
                    }
                }
            }
        }
        let mut singer = bank_name
            .clone()
            .unwrap_or_else(|| "VOCALOID7 Voice".to_owned())
            .replace('_', " ");
        for (name, bytes) in files {
            if name.to_ascii_lowercase().ends_with(".json")
                && name.to_ascii_lowercase().contains("stylepreset")
            {
                let text = String::from_utf8_lossy(bytes);
                if let Some(value) = json_string_value(&text, "SingerName") {
                    singer = value;
                }
                break;
            }
        }
        let major = version
            .as_deref()
            .and_then(|v| v.split('.').next())
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or(7);
        Self {
            display_name: format!("{singer} (V{major})"),
        }
    }
}

fn json_string_value(text: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let start = text.find(&needle)?;
    let mut rest = &text[start + needle.len()..];
    rest = rest.trim_start();
    rest = rest.strip_prefix(':')?.trim_start();
    rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].to_owned())
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
struct Entry {
    index: usize,
    flags: u16,
    expanded_size: u64,
    compressed_size: u64,
    data_offset: u64,
    volume: u16,
    link_flags: u8,
    dir_index: u16,
    name: String,
    dir_name: String,
}

struct InstallShield<'a> {
    data: &'a [u8],
    header_pos: usize,
    version: u32,
    major: i32,
    entries: Vec<Entry>,
    candidate_positions: Vec<usize>,
}

struct VoiceFile {
    entry: Entry,
    zip_path: String,
}

struct Voicebank {
    folder: String,
    files: Vec<VoiceFile>,
}

fn u16_at(data: &[u8], offset: usize) -> Result<u16> {
    ensure!(offset + 2 <= data.len(), "truncated u16 at {offset}");
    Ok(u16::from_le_bytes([data[offset], data[offset + 1]]))
}
fn u32_at(data: &[u8], offset: usize) -> Result<u32> {
    ensure!(offset + 4 <= data.len(), "truncated u32 at {offset}");
    Ok(u32::from_le_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ]))
}
fn u64_at(data: &[u8], offset: usize) -> Result<u64> {
    ensure!(offset + 8 <= data.len(), "truncated u64 at {offset}");
    Ok(u64::from_le_bytes(
        data[offset..offset + 8].try_into().unwrap(),
    ))
}

fn major_version(version: u32) -> i32 {
    if version >> 24 == 1 {
        ((version >> 12) & 0xf) as i32
    } else if version >> 24 == 2 || version >> 24 == 4 {
        let value = version & 0xffff;
        if value != 0 {
            (value / 100) as i32
        } else {
            0
        }
    } else {
        0
    }
}

impl<'a> InstallShield<'a> {
    fn parse(data: &'a [u8]) -> Result<Self> {
        let mut header_pos = None;
        let mut search = 0usize;
        while let Some(found) = find(&data[search..], IS_CAB_MAGIC) {
            let pos = search + found;
            search = pos + 4;
            if pos + 20 > data.len() {
                break;
            }
            let version = u32_at(data, pos + 4)?;
            let cab_off = u32_at(data, pos + 12)? as usize;
            let cab_size = u32_at(data, pos + 16)? as usize;
            if cab_size == 0 || cab_off == 0 {
                continue;
            }
            let Some(base) = pos.checked_add(cab_off) else {
                continue;
            };
            if base + 0x30 > data.len() || base + cab_size > data.len() {
                continue;
            }
            if major_version(version) < 6 {
                continue;
            }
            let ft_off = u32_at(data, base + 0x0c)? as usize;
            let dir_count = u32_at(data, base + 0x1c)? as usize;
            let file_count = u32_at(data, base + 0x28)? as usize;
            let ft2 = u32_at(data, base + 0x2c)? as usize;
            if file_count == 0 || file_count > 200_000 || dir_count > 10_000 {
                continue;
            }
            let header_end = base
                .saturating_add(ft_off)
                .saturating_add(ft2)
                .saturating_add(file_count.saturating_mul(0x57));
            if header_end > data.len() {
                continue;
            }
            if Self::parse_entries(data, pos, version, base, ft_off, dir_count, file_count, ft2)
                .is_ok()
            {
                header_pos = Some(pos);
                break;
            }
        }
        let header_pos = header_pos.ok_or_else(|| {
            anyhow!("no InstallShield voicebank header found (is this a VOCALOID7 voicebank installer?)")
        })?;
        let version = u32_at(data, header_pos + 4)?;
        let major = major_version(version);
        let cab_off = u32_at(data, header_pos + 12)? as usize;
        let base = header_pos + cab_off;
        let ft_off = u32_at(data, base + 0x0c)? as usize;
        let dir_count = u32_at(data, base + 0x1c)? as usize;
        let file_count = u32_at(data, base + 0x28)? as usize;
        let ft2 = u32_at(data, base + 0x2c)? as usize;
        let entries = Self::parse_entries(
            data, header_pos, version, base, ft_off, dir_count, file_count, ft2,
        )?;
        let mut candidate_positions = Vec::new();
        let mut start = 0usize;
        while let Some(found) = find(&data[start..], IS_CAB_MAGIC) {
            let pos = start + found;
            start = pos + 4;
            if pos == header_pos || pos + 20 > data.len() {
                continue;
            }
            if u32_at(data, pos + 4).ok() != Some(version) {
                continue;
            }
            candidate_positions.push(pos);
        }
        Ok(Self {
            data,
            header_pos,
            version,
            major,
            entries,
            candidate_positions,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn parse_entries(
        data: &[u8],
        _header_pos: usize,
        _version: u32,
        base: usize,
        ft_off: usize,
        dir_count: usize,
        file_count: usize,
        ft2: usize,
    ) -> Result<Vec<Entry>> {
        let table = base + ft_off;
        let mut dirs = Vec::with_capacity(dir_count);
        for index in 0..dir_count {
            let value = u32_at(data, table + index * 4)? as usize;
            let offset = table + value;
            dirs.push(read_utf16z(data, offset)?);
        }
        let descriptors = table + ft2;
        let mut entries = Vec::with_capacity(file_count);
        for index in 0..file_count {
            let offset = descriptors + index * 0x57;
            let flags = u16_at(data, offset)?;
            let expanded_size = u64_at(data, offset + 2)?;
            let compressed_size = u64_at(data, offset + 10)?;
            let data_offset = u64_at(data, offset + 18)?;
            let name_offset = u32_at(data, offset + 0x3a)? as usize;
            let dir_index = u16_at(data, offset + 0x3e)?;
            let link_flags = data[offset + 0x54];
            let volume = u16_at(data, offset + 0x55)?;
            let name = read_utf16z(data, table + name_offset).unwrap_or_default();
            let dir_name = dirs.get(dir_index as usize).cloned().unwrap_or_default();
            entries.push(Entry {
                index,
                flags,
                expanded_size,
                compressed_size,
                data_offset,
                volume,
                link_flags,
                dir_index,
                name,
                dir_name,
            });
        }
        ensure!(
            entries
                .iter()
                .any(|entry| entry.name.ends_with(".vmanifest")),
            "no voicebank manifest in installer"
        );
        Ok(entries)
    }

    fn find_voicebank(&self) -> Result<Voicebank> {
        let manifest = self
            .entries
            .iter()
            .find(|entry| {
                entry.flags & FILE_INVALID == 0
                    && entry.data_offset != 0
                    && entry.name.ends_with(".vmanifest")
            })
            .ok_or_else(|| anyhow!("installer has no .vmanifest voicebank"))?;
        let folder = manifest.dir_name.replace('\\', "/");
        ensure!(!folder.is_empty(), "voicebank manifest has no folder");
        let prefix = format!("{}\\", manifest.dir_name);
        let mut files = Vec::new();
        for entry in &self.entries {
            if entry.flags & FILE_INVALID != 0
                || entry.data_offset == 0
                || entry.link_flags & 1 != 0
                || entry.name.is_empty()
                || entry.dir_name.is_empty()
            {
                continue;
            }
            if entry.dir_name != manifest.dir_name && !entry.dir_name.starts_with(&prefix) {
                continue;
            }
            let relative = if entry.dir_name == manifest.dir_name {
                entry.name.clone()
            } else {
                let tail = &entry.dir_name[prefix.len()..];
                format!("{}/{}", tail.replace('\\', "/"), entry.name)
            };
            if relative.to_ascii_lowercase().ends_with(".bmp") {
                continue;
            }
            files.push(VoiceFile {
                entry: entry.clone(),
                zip_path: relative.replace('\\', "/"),
            });
        }
        files.sort_by(|a, b| a.zip_path.cmp(&b.zip_path));
        ensure!(!files.is_empty(), "voicebank has no files");
        Ok(Voicebank { folder, files })
    }

    fn read_file(&self, entry: &Entry) -> Result<Vec<u8>> {
        if entry.flags & FILE_SPLIT != 0 {
            bail!("split InstallShield files are not supported");
        }
        let mut errors = Vec::new();
        for &pos in &self.candidate_positions {
            match self.decode_from(pos, entry) {
                Ok(bytes) => return Ok(bytes),
                Err(error) => errors.push(format!("{}: {error}", pos)),
            }
        }
        let _ = self.major;
        let _ = self.version;
        let _ = self.header_pos;
        bail!(
            "could not locate data for {} (flags {:#x}); tried {} candidates ({})",
            entry.name,
            entry.flags,
            self.candidate_positions.len(),
            errors.into_iter().take(3).collect::<Vec<_>>().join("; ")
        )
    }

    fn decode_from(&self, volume_pos: usize, entry: &Entry) -> Result<Vec<u8>> {
        let base = volume_pos
            .checked_add(entry.data_offset as usize)
            .ok_or_else(|| anyhow!("offset overflow"))?;
        if entry.flags & FILE_COMPRESSED != 0 {
            let end = base
                .checked_add(entry.compressed_size as usize)
                .ok_or_else(|| anyhow!("size overflow"))?;
            if end > self.data.len() {
                bail!("compressed data outside file");
            }
            let mut cursor = base;
            let mut output = Vec::with_capacity(entry.expanded_size as usize);
            let mut raw_chunks = Vec::new();
            while cursor < end {
                if cursor + 2 > end {
                    bail!("truncated chunk header");
                }
                let len = u16::from_le_bytes([self.data[cursor], self.data[cursor + 1]]) as usize;
                cursor += 2;
                if len == 0 {
                    bail!("empty compression chunk");
                }
                if cursor + len > end {
                    bail!("compression chunk outside data");
                }
                raw_chunks.push((cursor, len));
                cursor += len;
            }
            for (offset, len) in raw_chunks {
                let mut chunk = self.data[offset..offset + len].to_vec();
                if entry.flags & FILE_OBFUSCATED != 0 {
                    // InstallShield obfuscation is applied to the raw stream when flagged.
                    // The voicebank format does not use it; keep an explicit error.
                    bail!("obfuscated compressed files are not supported");
                }
                let mut decoder = flate2::read::DeflateDecoder::new(chunk.as_slice());
                let mut part = Vec::new();
                decoder
                    .read_to_end(&mut part)
                    .map_err(|error| anyhow!("deflate failed: {error}"))?;
                chunk.clear();
                output.extend_from_slice(&part);
                if output.len() > entry.expanded_size as usize {
                    bail!("decompressed data is larger than expected");
                }
            }
            if output.len() != entry.expanded_size as usize {
                bail!(
                    "decompressed {} bytes, expected {}",
                    output.len(),
                    entry.expanded_size
                );
            }
            Ok(output)
        } else {
            let end = base
                .checked_add(entry.expanded_size as usize)
                .ok_or_else(|| anyhow!("size overflow"))?;
            if end > self.data.len() {
                bail!("data outside file");
            }
            Ok(self.data[base..end].to_vec())
        }
    }
}

fn read_utf16z(data: &[u8], offset: usize) -> Result<String> {
    ensure!(offset + 2 <= data.len(), "string offset outside file");
    let mut end = offset;
    while end + 1 < data.len() && (data[end] != 0 || data[end + 1] != 0) {
        end += 2;
    }
    let mut units = Vec::with_capacity((end - offset) / 2);
    for pair in data[offset..end].chunks_exact(2) {
        units.push(u16::from_le_bytes([pair[0], pair[1]]));
    }
    Ok(String::from_utf16_lossy(&units))
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn print_report(archive: &InstallShield<'_>, voice: &Voicebank, inner: Option<&str>) {
    let manifest = voice
        .files
        .iter()
        .find(|file| file.zip_path.ends_with(".vmanifest"));
    let mut bank = None;
    let mut version = None;
    let mut voice_types = Vec::new();
    if let Some(file) = manifest {
        if let Ok(bytes) = archive.read_file(&file.entry) {
            let text = String::from_utf8_lossy(&bytes);
            for line in text.lines() {
                let line = line.trim();
                if let Some(value) = line.strip_prefix("BankName=\"") {
                    bank = value.strip_suffix('"').map(str::to_owned);
                } else if let Some(value) = line.strip_prefix("Version=\"") {
                    version = value.strip_suffix('"').map(str::to_owned);
                } else if let Some(value) = line.strip_prefix("VoiceTypeName=\"") {
                    if let Some(name) = value.strip_suffix('"') {
                        voice_types.push(name.to_owned());
                    }
                }
            }
        }
    }
    println!(
        "installer: {} bytes{}",
        archive.data.len(),
        inner.map(|name| format!(" ({name})")).unwrap_or_default()
    );
    println!(
        "voicebank: {} {}  folder={}",
        bank.as_deref().unwrap_or("?"),
        version.as_deref().unwrap_or("?"),
        voice.folder
    );
    if !voice_types.is_empty() {
        println!("voice types: {}", voice_types.join(", "));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_timing_model_to_vocaloid7() {
        let input = b"Format=\"vocaloid/7/voice-bank-manifest.v1\"\r\nTModelName=\"custom\"\r\nTModelHash=\"abc\"\r\n";
        let output = String::from_utf8(rewrite_manifest(input)).unwrap();
        assert!(output.contains("TModelName=\"VOCALOID7\""));
        assert!(output.contains("TModelHash=\"abc\""));
    }

    #[test]
    fn extracts_json_string_value() {
        assert_eq!(
            json_string_value(r#"{"SingerName": "AI Megpoid"}"#, "SingerName").as_deref(),
            Some("AI Megpoid")
        );
    }
}
