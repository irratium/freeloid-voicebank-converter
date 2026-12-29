mod crc32;
mod filters;
mod freearc;
mod json;
mod lzma;
mod tarxz;
mod v7;

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use freearc::FaArchive;
use json::Json;
use tarxz::TarXzWriter;

static TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

struct TempDir {
    path: PathBuf,
    keep: bool,
}

impl TempDir {
    fn new(base: &Path, tag: &str, keep: bool) -> Result<Self, String> {
        fs::create_dir_all(base).map_err(|e| format!("mkdir {}: {e}", base.display()))?;
        let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let p = base.join(format!(".tmp-{tag}-{}-{n}", std::process::id()));
        fs::create_dir_all(&p).map_err(|e| format!("mkdir {}: {e}", p.display()))?;
        Ok(Self { path: p, keep })
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

struct Options {
    out_dir: PathBuf,
    keep_temp: bool,
    seven_zip: String,
    innoextract: Option<String>,
}

#[derive(Clone)]
struct Bank {
    /// Display name shown in Freeloid (from .vvd VOICENAME, fallback to DDI stem).
    name: String,
    /// Original DDI/DDB/VVD file stem.
    stem: String,
    id: String,
}

#[derive(Clone)]
struct ExtractedEntry {
    src: PathBuf,
    rel: String,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("{}", usage());
        std::process::exit(2);
    }
    let result = match args[0].as_str() {
        "-h" | "--help" => {
            print!("{}", usage());
            return;
        }
        "v4" => run_v4(&args[1..]),
        "v7" => v7::run(&args[1..]).map_err(|error| format!("{error:#}")),
        other => Err(format!("unknown subcommand '{other}'\n\n{}", usage())),
    };
    if let Err(error) = result {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

fn usage() -> String {
    format!(
        r#"freeloid-voicebank-converter {}
Convert VOCALOID4 and VOCALOID7 voicebank installers into Freeloid-compatible archives.

Usage:
  freeloid-voicebank-converter v4 [OPTIONS] <INPUT>...
  freeloid-voicebank-converter v7 [OPTIONS] <INPUT.exe|zip> <OUTPUT.zip>

V4 produces .tar.xz archives; V7 produces .zip archives.
Run `freeloid-voicebank-converter v4 --help` or `v7 --help` for options.

Note: VOCALOID7.vtmg is not bundled. Obtain it separately and pass it with
--vtmg or place it next to the V7 installer.
"#,
        env!("CARGO_PKG_VERSION")
    )
}

fn run_v4(args: &[String]) -> Result<(), String> {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        print_usage();
        return Ok(());
    }
    if args.is_empty() {
        return Err("no input given\n\nRun `v4 --help` for usage.".into());
    }
    let mut out_dir = PathBuf::from("voicebank_archives");
    let mut keep_temp = false;
    let mut seven_zip = "7z".to_string();
    let mut innoextract: Option<String> = None;
    let mut inputs: Vec<String> = Vec::new();
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "-o" | "--out" => {
                i += 1;
                if i >= args.len() {
                    return Err("missing value for --out".into());
                }
                out_dir = PathBuf::from(&args[i]);
            }
            "--keep-temp" => keep_temp = true,
            "--7z" => {
                i += 1;
                if i >= args.len() {
                    return Err("missing value for --7z".into());
                }
                seven_zip = args[i].clone();
            }
            "--innoextract" => {
                i += 1;
                if i >= args.len() {
                    return Err("missing value for --innoextract".into());
                }
                innoextract = Some(args[i].clone());
            }
            s if s.starts_with('-') => {
                return Err(format!("unknown option: {s}\n\n{}", v4_usage()));
            }
            s => inputs.push(s.to_string()),
        }
        i += 1;
    }
    if inputs.is_empty() {
        return Err("no input given".into());
    }
    fs::create_dir_all(&out_dir).map_err(|e| format!("mkdir {}: {e}", out_dir.display()))?;
    let opts = Options {
        out_dir,
        keep_temp,
        seven_zip,
        innoextract,
    };
    let mut failed = false;
    for inp in &inputs {
        if let Err(e) = process_input(inp, &opts) {
            eprintln!("ERROR [{inp}]: {e}");
            failed = true;
        }
    }
    if failed {
        return Err("one or more inputs failed".into());
    }
    Ok(())
}

fn v4_usage() -> String {
    format!(
        r#"freeloid-voicebank-converter {}
Convert VOCALOID4 voicebank installers into clean per-voicebank .tar.xz archives.

Usage: freeloid-voicebank-converter v4 [OPTIONS] <INPUT>...
  <INPUT> can be an installer/archive (.rar/.zip/.7z), an extracted
  installer directory, or a directory containing several archives.
Options:
  -o, --out <DIR>        output directory (default: ./voicebank_archives)
  --keep-temp            keep temporary extraction directories
  --7z <PATH>            path to 7z executable (default: 7z)
  --innoextract <PATH>   innoextract executable for Inno Setup payload installers
"#,
        env!("CARGO_PKG_VERSION")
    )
}

fn print_usage() {
    print!("{}", v4_usage());
}

fn process_input(input: &str, opts: &Options) -> Result<(), String> {
    let p = PathBuf::from(input);
    if !p.exists() {
        return Err(format!("input does not exist: {input}"));
    }
    if p.is_file() {
        if is_archive_file(&p) {
            return process_outer_archive(&p, opts);
        }
        return Err(format!(
            "unsupported input file (expected .rar/.zip/.7z): {input}"
        ));
    }
    let bundles = find_bundles(&p)?;
    if !bundles.is_empty() {
        for b in bundles {
            process_bundle(&b, opts)?;
        }
        return Ok(());
    }
    // Batch directory: process archives inside.
    let mut archives = Vec::new();
    collect_archives(&p, &mut archives)?;
    archives.sort();
    if archives.is_empty() {
        return Err(format!(
            "no installer bundles or archives found in {}",
            p.display()
        ));
    }
    let mut failed = false;
    for a in archives {
        if let Err(e) = process_outer_archive(&a, opts) {
            eprintln!("ERROR [{}]: {e}", a.display());
            failed = true;
        }
    }
    if failed {
        Err("one or more inputs failed".into())
    } else {
        Ok(())
    }
}

fn is_archive_file(p: &Path) -> bool {
    matches!(
        p.extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("rar" | "zip" | "7z")
    )
}

fn collect_archives(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(|e| format!("readdir {}: {e}", dir.display()))?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            // Do not recurse into already extracted bundle directories.
            if quickly_has_bundle_marker(&p) {
                continue;
            }
            collect_archives(&p, out)?;
        } else if p.is_file() && is_archive_file(&p) {
            out.push(p);
        }
    }
    Ok(())
}

fn quickly_has_bundle_marker(dir: &Path) -> bool {
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            if name == "setup.bin" || (name.starts_with("setup") && name.ends_with(".bin")) {
                return true;
            }
        }
    }
    false
}

fn find_bundles(root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut dirs = Vec::new();
    collect_dirs(root, &mut dirs)?;
    dirs.sort();
    let mut candidates = Vec::new();
    for d in &dirs {
        if is_bundle_dir(d) {
            candidates.push(d.clone());
        }
    }
    // Remove nested bundle dirs if an ancestor is already selected.
    let mut result = Vec::new();
    for c in candidates {
        if result.iter().any(|r: &PathBuf| c.starts_with(r)) {
            continue;
        }
        result.push(c);
    }
    Ok(result)
}

fn collect_dirs(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    out.push(dir.to_path_buf());
    let rd = match fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => return Ok(()),
    };
    let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            if name.starts_with('.') {
                continue;
            }
            collect_dirs(&p, out)?;
        }
    }
    Ok(())
}

fn is_bundle_dir(dir: &Path) -> bool {
    let rd = match fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => return false,
    };
    let mut has_freearc_setup = false;
    let mut has_setup_slice = false;
    let mut exes = Vec::new();
    for e in rd.flatten() {
        if !e.path().is_file() {
            continue;
        }
        let name = e.file_name().to_string_lossy().to_ascii_lowercase();
        if name == "setup.bin" {
            if let Ok(mut f) = File::open(e.path()) {
                let mut h = [0u8; 4];
                if f.read_exact(&mut h).is_ok() && &h == b"ArC\x01" {
                    has_freearc_setup = true;
                }
            }
        } else if name.ends_with(".bin")
            && (name.contains("setup-") || name.contains("setup_") || name.starts_with("setup"))
        {
            has_setup_slice = true;
        } else if name.ends_with(".exe") {
            exes.push(e.path());
        }
    }
    if has_freearc_setup {
        return true;
    }
    if has_setup_slice && !exes.is_empty() {
        return true;
    }
    // Single-file Inno payload installer (no setup.bin).
    if !exes.is_empty() {
        for exe in &exes {
            if is_inno_installer(exe) {
                // If it only wraps an external FreeArc setup.bin, setup.bin would exist here
                // and the branch above already returned true.
                return true;
            }
        }
    }
    false
}

fn process_outer_archive(archive: &Path, opts: &Options) -> Result<(), String> {
    let tmp = TempDir::new(&opts.out_dir, "outer", opts.keep_temp)?;
    println!("==> extracting outer archive: {}", archive.display());
    run_cmd(
        &opts.seven_zip,
        &[
            "x",
            "-y",
            &format!("-o{}", tmp.path.display()),
            &archive.to_string_lossy(),
        ],
        None,
    )?;
    let bundles = find_bundles(&tmp.path)?;
    if bundles.is_empty() {
        return Err(format!(
            "no installer bundle found inside {}",
            archive.display()
        ));
    }
    for b in bundles {
        process_bundle(&b, opts)?;
    }
    Ok(())
}

fn run_cmd(prog: &str, args: &[&str], cwd: Option<&Path>) -> Result<String, String> {
    let mut cmd = Command::new(prog);
    cmd.args(args);
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    let out = cmd
        .output()
        .map_err(|e| format!("failed to run {prog}: {e}"))?;
    if !out.status.success() {
        let mut msg = format!("{prog} exited with {}: ", out.status);
        msg.push_str(&String::from_utf8_lossy(&out.stderr));
        msg.push_str(&String::from_utf8_lossy(&out.stdout));
        return Err(msg);
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn is_inno_installer(path: &Path) -> bool {
    let sig = b"Inno Setup Setup Data";
    match fs::read(path) {
        Ok(d) => d.windows(sig.len()).any(|w| w == sig),
        Err(_) => false,
    }
}

fn walk_files(
    root: &Path,
    skip_prefix: Option<&Path>,
    out: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let rd = match fs::read_dir(root) {
        Ok(r) => r,
        Err(e) => return Err(format!("readdir {}: {e}", root.display())),
    };
    let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if let Some(skip) = skip_prefix {
            if p == skip {
                continue;
            }
        }
        if p.is_dir() {
            if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                if name.starts_with(".tmp-") || name == "voicebank_archives" {
                    continue;
                }
            }
            walk_files(&p, skip_prefix, out)?;
        } else if p.is_file() {
            out.push(p);
        }
    }
    Ok(())
}

fn process_bundle(bundle_root: &Path, opts: &Options) -> Result<(), String> {
    println!("==> bundle: {}", bundle_root.display());
    let work = TempDir::new(&opts.out_dir, "bundle", opts.keep_temp)?;
    // Locate FreeArc setup.bin at bundle root.
    let mut setup_bin: Option<PathBuf> = None;
    let mut exes: Vec<PathBuf> = Vec::new();
    let mut slices: Vec<PathBuf> = Vec::new();
    if let Ok(rd) = fs::read_dir(bundle_root) {
        let mut entries: Vec<_> = rd.filter_map(|e| e.ok()).map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            if !p.is_file() {
                continue;
            }
            let name = p
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_ascii_lowercase();
            if name == "setup.bin" {
                if let Ok(mut f) = File::open(&p) {
                    let mut h = [0u8; 4];
                    if f.read_exact(&mut h).is_ok() && &h == b"ArC\x01" {
                        setup_bin = Some(p);
                    }
                }
            } else if name.ends_with(".exe") {
                exes.push(p);
            } else if name.ends_with(".bin") && name.contains("setup") {
                slices.push(p);
            }
        }
    }
    if let Some(setup) = setup_bin {
        process_freearc_bundle(bundle_root, &setup, &work.path, opts)
    } else if !exes.is_empty() {
        // Try Inno Setup extraction (handles slice-based installers such as setup.exe + setup-1.bin).
        process_inno_bundle(bundle_root, &exes, &work.path, opts)
    } else if !slices.is_empty() {
        Err(format!(
            "{}: found setup .bin slices but no .exe",
            bundle_root.display()
        ))
    } else {
        Err(format!(
            "{}: no FreeArc setup.bin or installer exe found",
            bundle_root.display()
        ))
    }
}

fn find_innoextract(opts: &Options) -> String {
    if let Some(p) = &opts.innoextract {
        return p.clone();
    }
    // Prefer the patched innoextract from this repository when present (supports Inno 6.3).
    let bundled = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../research/inno_test/innoextract-master/build/innoextract");
    if bundled.exists() {
        return bundled.to_string_lossy().into_owned();
    }
    "innoextract".to_string()
}

fn is_image_attachment(rel: &str) -> bool {
    let ext = Path::new(rel)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "bmp" | "png" | "jpg" | "jpeg" | "gif" | "webp" | "tif" | "tiff" | "ico"
    )
}

fn is_audio_attachment(rel: &str) -> bool {
    let ext = Path::new(rel)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(ext.as_str(), "wav" | "flac" | "aif" | "aiff" | "ogg")
}

fn is_bank_extra(rel: &str) -> bool {
    is_image_attachment(rel) || is_audio_attachment(rel)
}

fn decode_vvd_text(path: &Path) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    let decoded: Vec<u8> = bytes.into_iter().map(|b| b ^ 0x1a).collect();
    String::from_utf8(decoded).ok()
}

fn parse_vvd_meta(path: &Path) -> (Option<String>, Option<String>) {
    let Some(text) = decode_vvd_text(path) else {
        return (None, None);
    };
    let field = |key: &str| -> Option<String> {
        let marker = format!("\"{key}\":=:\"");
        let start = text.find(&marker)? + marker.len();
        let end = text[start..].find('"')?;
        let value = text[start..start + end].trim();
        (!value.is_empty()).then(|| value.to_owned())
    };
    (field("VOICENAME"), field("VOICEIDSTR"))
}

struct ArtCandidate {
    rel: String,
    width: u32,
    height: u32,
}

fn image_dimensions(path: &Path) -> Option<(u32, u32)> {
    let data = fs::read(path).ok()?;
    if data.len() >= 24 && &data[..8] == b"\x89PNG\r\n\x1a\n" {
        let w = u32::from_be_bytes(data[16..20].try_into().ok()?);
        let h = u32::from_be_bytes(data[20..24].try_into().ok()?);
        return Some((w, h));
    }
    if data.len() >= 26 && &data[..2] == b"BM" {
        let w = i32::from_le_bytes(data[18..22].try_into().ok()?) as i64;
        let h = i32::from_le_bytes(data[22..26].try_into().ok()?) as i64;
        return Some((w.unsigned_abs() as u32, h.unsigned_abs() as u32));
    }
    if data.len() >= 10 && (&data[..6] == b"GIF87a" || &data[..6] == b"GIF89a") {
        let w = u16::from_le_bytes(data[6..8].try_into().ok()?) as u32;
        let h = u16::from_le_bytes(data[8..10].try_into().ok()?) as u32;
        return Some((w, h));
    }
    if data.len() >= 4 && data[0] == 0xFF && data[1] == 0xD8 {
        let mut i = 2usize;
        while i + 9 < data.len() {
            if data[i] != 0xFF {
                i += 1;
                continue;
            }
            let marker = data[i + 1];
            if marker == 0xD8 || marker == 0xD9 {
                i += 2;
                continue;
            }
            if i + 4 > data.len() {
                break;
            }
            let len = u16::from_be_bytes([data[i + 2], data[i + 3]]) as usize;
            if matches!(marker, 0xC0..=0xC2) && i + 9 <= data.len() {
                let h = u16::from_be_bytes([data[i + 5], data[i + 6]]) as u32;
                let w = u16::from_be_bytes([data[i + 7], data[i + 8]]) as u32;
                return Some((w, h));
            }
            if len < 2 {
                break;
            }
            i += 2 + len;
        }
    }
    if data.len() >= 10 && &data[..4] == b"\x00\x00\x01\x00" {
        let w = data[6] as u32;
        let h = data[7] as u32;
        return Some((if w == 0 { 256 } else { w }, if h == 0 { 256 } else { h }));
    }
    None
}

fn collect_art_candidates(entries: &[ExtractedEntry]) -> Vec<ArtCandidate> {
    let mut out = Vec::new();
    for e in entries {
        if !is_image_attachment(&e.rel) {
            continue;
        }
        let (width, height) = image_dimensions(&e.src).unwrap_or((0, 0));
        out.push(ArtCandidate {
            rel: e.rel.clone(),
            width,
            height,
        });
    }
    out
}

fn name_score(rel: &str, words: &[&str]) -> i32 {
    let lower = rel.to_ascii_lowercase();
    if words.iter().any(|word| lower.contains(word)) {
        100
    } else {
        0
    }
}

fn select_artwork(entries: &[ExtractedEntry]) -> (Option<usize>, Option<usize>) {
    let candidates = collect_art_candidates(entries);
    if candidates.is_empty() {
        return (None, None);
    }
    let mut best_portrait: Option<(i32, usize)> = None;
    let mut best_icon: Option<(i32, usize)> = None;
    for (idx, c) in candidates.iter().enumerate() {
        let ratio = if c.width > 0 && c.height > 0 {
            c.width as f32 / c.height as f32
        } else {
            1.0
        };
        let mut portrait_score = name_score(
            &c.rel,
            &["portrait", "standing", "character", "wizard", "voice"],
        );
        if c.height > c.width && c.width > 0 {
            portrait_score += 50;
        }
        if (ratio - 0.6).abs() < 0.12 {
            portrait_score += 15;
        }
        let icon_name_score = name_score(&c.rel, &["icon", "logo", "avatar"]);
        let mut icon_score = icon_name_score;
        let squareness = ratio.min(1.0 / ratio.max(1e-6));
        let square_icon = squareness >= 0.85;
        if square_icon {
            icon_score += 80;
        }
        // Prefer higher-resolution images when the scores tie.
        let resolution =
            ((c.width as u64) * (c.height as u64)).min(i32::MAX as u64) as i32 / 1_000_000;
        portrait_score += resolution;
        icon_score += resolution;
        if best_portrait.is_none_or(|(best, _)| portrait_score > best) {
            best_portrait = Some((portrait_score, idx));
        }
        if icon_name_score > 0 || square_icon {
            if best_icon.is_none_or(|(best, _)| icon_score > best) {
                best_icon = Some((icon_score, idx));
            }
        }
    }
    let portrait = best_portrait.map(|(_, idx)| idx);
    let icon = best_icon.map(|(_, idx)| idx);
    match (icon, portrait) {
        (None, Some(p)) => (Some(p), Some(p)),
        (Some(i), None) => (Some(i), Some(i)),
        other => other,
    }
}

fn discover_banks_from_files(
    entries: &[ExtractedEntry],
) -> Result<Vec<(Bank, Vec<usize>)>, String> {
    let mut ddi_indices = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        if e.rel.to_ascii_lowercase().ends_with(".ddi") {
            ddi_indices.push(i);
        }
    }
    if ddi_indices.is_empty() {
        return Err("no .ddi voicebank files found".into());
    }
    let mut groups: Vec<(Bank, Vec<usize>)> = Vec::new();
    for di in ddi_indices {
        let rel = &entries[di].rel;
        let (folder, fname) = match rel.rsplit_once('/') {
            Some((a, b)) => (a.to_string(), b.to_string()),
            None => (String::new(), rel.clone()),
        };
        let stem = fname[..fname.len() - 4].to_string();
        let folder_id = folder
            .rsplit('/')
            .next()
            .map(|s| s.to_string())
            .unwrap_or_default();
        let vvd_meta = entries.iter().find_map(|e| {
            let (efolder, efname) = match e.rel.rsplit_once('/') {
                Some((a, b)) => (a, b),
                None => ("", e.rel.as_str()),
            };
            if efolder == folder
                && efname.to_ascii_lowercase().ends_with(".vvd")
                && efname[..efname.len().saturating_sub(4)].eq_ignore_ascii_case(&stem)
            {
                Some(parse_vvd_meta(&e.src))
            } else {
                None
            }
        });
        let (vvd_name, vvd_id) = vvd_meta.unwrap_or((None, None));
        let name = vvd_name.unwrap_or_else(|| stem.clone());
        let id = vvd_id
            .filter(|id| !id.trim().is_empty())
            .unwrap_or(folder_id);
        let bank = Bank { name, stem, id };
        let mut idxs = Vec::new();
        for (i, e) in entries.iter().enumerate() {
            if i == di {
                continue;
            }
            let eparent = match e.rel.rsplit_once('/') {
                Some((a, _)) => a,
                None => "",
            };
            if eparent == folder && is_allowed_attachment(&e.rel) {
                idxs.push(i);
            }
        }
        idxs.push(di);
        groups.push((bank, idxs));
    }
    Ok(groups)
}

fn is_allowed_attachment(rel: &str) -> bool {
    let ext = Path::new(rel)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "ddi"
            | "ddb"
            | "vvd"
            | "wav"
            | "flac"
            | "aif"
            | "aiff"
            | "ogg"
            | "bmp"
            | "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "tif"
            | "tiff"
            | "ico"
            | "txt"
            | "md"
            | "pdf"
            | "rtf"
            | "html"
            | "htm"
            | "csv"
            | "json"
            | "xml"
            | "ini"
            | "lua"
            | "lub"
            | "udc"
            | "ppdb"
    )
}

fn normalize_key(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

fn bank_match_keys(bank: &Bank) -> Vec<String> {
    let mut keys = Vec::new();
    let mut add = |s: &str| {
        let n = normalize_key(s);
        if n.len() >= 5 && !keys.contains(&n) {
            keys.push(n);
        }
    };
    add(&bank.name);
    add(&bank.stem);
    add(&bank.id);
    for part in bank.name.split('_').chain(bank.stem.split('_')) {
        let lower = part.to_ascii_lowercase();
        if lower.len() >= 3
            && !matches!(
                lower.as_str(),
                "evec" | "voice" | "v4x" | "bank" | "original" | "native"
            )
        {
            add(part);
        }
    }
    let n = bank.name.to_ascii_lowercase();
    for suf in ["_evec", "_original", "_native"] {
        if let Some(stripped) = n.strip_suffix(suf) {
            add(stripped);
        }
    }
    // Strip all trailing _words if long enough? keep exact / common suffix only.
    keys
}

fn assign_extras(extras: &[ExtractedEntry], banks: &[Bank]) -> Vec<(usize, bool)> {
    if banks.len() <= 1 {
        return extras.iter().map(|_| (0usize, false)).collect();
    }
    let keys: Vec<Vec<String>> = banks.iter().map(bank_match_keys).collect();
    let mut ass = Vec::new();
    for e in extras {
        let pn = normalize_key(&e.rel);
        let mut best: Option<(usize, usize)> = None;
        let mut tie = false;
        for (bi, bks) in keys.iter().enumerate() {
            let mut score = 0usize;
            for k in bks {
                if pn.contains(k) && k.len() > score {
                    score = k.len();
                }
            }
            if score > 0 {
                match best {
                    None => {
                        best = Some((bi, score));
                        tie = false;
                    }
                    Some((_, bs)) if score > bs => {
                        best = Some((bi, score));
                        tie = false;
                    }
                    Some((_, bs)) if score == bs => {
                        tie = true;
                    }
                    _ => {}
                }
            }
        }
        if let Some((bi, _)) = best {
            if tie {
                ass.push((usize::MAX, true));
            } else {
                ass.push((bi, false));
            }
        } else {
            ass.push((usize::MAX, true));
        }
    }
    ass
}

fn build_voicebank_json(
    bank: &Bank,
    ddb: &str,
    ddi: &str,
    vvd: Option<&str>,
    icon: Option<&str>,
    portrait: Option<&str>,
) -> String {
    let mut j = Json::new();
    j.begin_obj();
    let mut fields: Vec<(&str, String)> = vec![
        ("format", "vocaloid4-voicebank".into()),
        ("name", bank.name.clone()),
        ("id", bank.id.clone()),
        ("ddb", ddb.into()),
        ("ddi", ddi.into()),
    ];
    if let Some(vvd) = vvd {
        fields.push(("vvd", vvd.into()));
    }
    if let Some(icon) = icon {
        fields.push(("icon", icon.into()));
    }
    if let Some(portrait) = portrait {
        fields.push(("portrait", portrait.into()));
    }
    fields.insert(1, ("format_version", "1".into()));
    for (i, (key, value)) in fields.iter().enumerate() {
        let comma = i + 1 < fields.len();
        if *key == "format_version" {
            j.field_u64(key, 1, comma);
        } else {
            j.field_str(key, value, comma);
        }
    }
    j.end_obj();
    j.finish()
}

fn safe_folder_name(stem: &str) -> String {
    let cleaned: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').to_string();
    if cleaned.is_empty() {
        "voicebank".into()
    } else {
        cleaned
    }
}

fn unique_entry_name(rel: &str, used: &mut std::collections::HashSet<String>) -> String {
    let raw = rel.replace('\\', "/");
    let base = raw.rsplit('/').next().unwrap_or("file");
    let safe: String = base
        .chars()
        .map(|c| {
            if c == '/'
                || c == '\\'
                || c == ':'
                || c == '*'
                || c == '?'
                || c == '"'
                || c == '<'
                || c == '>'
                || c == '|'
                || c.is_control()
            {
                '_'
            } else {
                c
            }
        })
        .collect();
    let safe = if safe.trim().is_empty() {
        "file".to_string()
    } else {
        safe
    };
    let mut candidate = safe.clone();
    let mut n = 2usize;
    while !used.insert(candidate.to_ascii_lowercase()) {
        let (stem, ext) = match candidate.rsplit_once('.') {
            Some((a, b)) => (a, format!(".{b}")),
            None => (candidate.as_str(), String::new()),
        };
        let base_stem = stem.trim_end_matches(|c: char| c == '_' || c.is_ascii_digit());
        candidate = format!("{base_stem}_{n}{ext}");
        n += 1;
    }
    candidate
}

fn write_bank_archive(
    out_dir: &Path,
    bank: &Bank,
    core_files: &[ExtractedEntry],
    extra_pool: &[ExtractedEntry],
) -> Result<(), String> {
    let has_ddb = core_files
        .iter()
        .any(|e| e.rel.to_ascii_lowercase().ends_with(".ddb"));
    let has_ddi = core_files
        .iter()
        .any(|e| e.rel.to_ascii_lowercase().ends_with(".ddi"));
    if !has_ddb || !has_ddi {
        return Err(format!("voicebank {} has no ddb/ddi pair", bank.name));
    }
    let out_name = safe_bank_archive_name(bank);
    let out_path = out_dir.join(&out_name);
    println!(
        "    writing archive for {} [{}] -> {}",
        bank.name,
        bank.id,
        out_path.display()
    );
    let folder = safe_folder_name(&bank.name);
    let mut used = std::collections::HashSet::new();
    let mut core_plan: Vec<(String, &ExtractedEntry)> = Vec::new();
    let mut ddb_name: Option<String> = None;
    let mut ddi_name: Option<String> = None;
    let mut vvd_name: Option<String> = None;
    for entry in core_files {
        let ext = Path::new(&entry.rel)
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !matches!(ext.as_str(), "ddb" | "ddi" | "vvd") {
            continue;
        }
        let name = unique_entry_name(&entry.rel, &mut used);
        match ext.as_str() {
            "ddb" if ddb_name.is_none() => ddb_name = Some(name.clone()),
            "ddi" if ddi_name.is_none() => ddi_name = Some(name.clone()),
            "vvd" if vvd_name.is_none() => vvd_name = Some(name.clone()),
            _ => {}
        }
        core_plan.push((name, entry));
    }
    let ddb_name = ddb_name.ok_or_else(|| "missing ddb".to_string())?;
    let ddi_name = ddi_name.ok_or_else(|| "missing ddi".to_string())?;
    let (icon_idx, portrait_idx) = select_artwork(extra_pool);
    let mut selected_names: std::collections::HashMap<usize, String> =
        std::collections::HashMap::new();
    let mut artwork_plan: Vec<(String, &ExtractedEntry)> = Vec::new();
    for idx in [icon_idx, portrait_idx].into_iter().flatten() {
        if selected_names.contains_key(&idx) {
            continue;
        }
        let candidate = &extra_pool[idx];
        let name = unique_entry_name(&candidate.rel, &mut used);
        selected_names.insert(idx, name.clone());
        artwork_plan.push((name, candidate));
    }
    let icon_name = icon_idx.and_then(|idx| selected_names.get(&idx).cloned());
    let portrait_name = portrait_idx.and_then(|idx| selected_names.get(&idx).cloned());
    let mut breath_files: Vec<&ExtractedEntry> = extra_pool
        .iter()
        .filter(|entry| is_audio_attachment(&entry.rel))
        .collect();
    breath_files.sort_by(|a, b| a.rel.cmp(&b.rel));
    let mut breath_plan: Vec<(String, &ExtractedEntry)> = Vec::new();
    for entry in breath_files {
        let name = unique_entry_name(&entry.rel, &mut used);
        breath_plan.push((name, entry));
    }
    let json = build_voicebank_json(
        bank,
        &ddb_name,
        &ddi_name,
        vvd_name.as_deref(),
        icon_name.as_deref(),
        portrait_name.as_deref(),
    );
    let temp_path = PathBuf::from(format!("{}.tmp", out_path.display()));
    let result = (|| -> Result<(), String> {
        let mut writer = TarXzWriter::create(&temp_path, 6)
            .map_err(|e| format!("create {}: {e}", temp_path.display()))?;
        let json_path = format!("{}/voicebank.json", folder);
        writer
            .add_bytes(&json_path, json.as_bytes())
            .map_err(|e| format!("add {}: {e}", json_path))?;
        for (name, entry) in &core_plan {
            let arc_path = format!("{}/{}", folder, name);
            writer
                .add_file(&arc_path, &entry.src)
                .map_err(|e| format!("add {}: {e}", arc_path))?;
        }
        for (name, entry) in &artwork_plan {
            let arc_path = format!("{}/{}", folder, name);
            writer
                .add_file(&arc_path, &entry.src)
                .map_err(|e| format!("add {}: {e}", arc_path))?;
        }
        for (name, entry) in &breath_plan {
            let arc_path = format!("{}/breaths/{}", folder, name);
            writer
                .add_file(&arc_path, &entry.src)
                .map_err(|e| format!("add {}: {e}", arc_path))?;
        }
        writer
            .finish()
            .map_err(|e| format!("finish {}: {e}", temp_path.display()))?;
        fs::rename(&temp_path, &out_path)
            .map_err(|e| format!("write {}: {e}", out_path.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result?;
    let out_size = fs::metadata(&out_path).map(|m| m.len()).unwrap_or(0);
    println!("      ok: {} ({} bytes)", out_path.display(), out_size);
    Ok(())
}

fn process_freearc_bundle(
    bundle_root: &Path,
    setup_bin: &Path,
    work: &Path,
    opts: &Options,
) -> Result<(), String> {
    let setup_str = setup_bin.to_string_lossy().into_owned();
    let setup_size = fs::metadata(setup_bin).map_err(|e| e.to_string())?.len();
    println!(
        "    parsing FreeArc archive: {} ({} bytes)",
        setup_bin.display(),
        setup_size
    );
    let fa = FaArchive::open(&setup_str)?;
    let inner_files = fa.all_files();
    if inner_files.is_empty() {
        return Err("FreeArc archive contains no files".into());
    }
    let extract_dir = work.join("setup_extracted");
    println!("    extracting {} inner files...", inner_files.len());
    fa.extract_all(&extract_dir, |name, size| {
        if size >= 1_000_000 {
            println!("      extracted {} ({} bytes)", name, size);
        }
    })?;
    let mut entries = Vec::new();
    for f in fa.all_files() {
        if !is_allowed_attachment(&f.path) {
            continue;
        }
        entries.push(ExtractedEntry {
            src: extract_dir.join(&f.path),
            rel: f.path.clone(),
        });
    }
    let mut banks_and_idxs = discover_banks_from_files(&entries)?;
    let all_banks: Vec<Bank> = banks_and_idxs.iter().map(|(b, _)| b.clone()).collect();
    let bank_entry_idxs: std::collections::HashSet<usize> = banks_and_idxs
        .iter()
        .flat_map(|(_, idxs)| idxs.iter().copied())
        .collect();
    let mut outer_extras: Vec<ExtractedEntry> = entries
        .iter()
        .enumerate()
        .filter(|(idx, _)| !bank_entry_idxs.contains(idx))
        .map(|(_, entry)| entry.clone())
        .collect();
    let mut all_paths = Vec::new();
    let skip = if opts.out_dir.starts_with(bundle_root) {
        Some(opts.out_dir.as_path())
    } else {
        None
    };
    walk_files(bundle_root, skip, &mut all_paths)?;
    for p in all_paths {
        let rel = p
            .strip_prefix(bundle_root)
            .unwrap_or(&p)
            .to_string_lossy()
            .replace('\\', "/");
        if is_allowed_attachment(&rel)
            && !outer_extras
                .iter()
                .any(|entry| entry.rel.eq_ignore_ascii_case(&rel))
        {
            outer_extras.push(ExtractedEntry { src: p, rel });
        }
    }
    let assignments = assign_extras(&outer_extras, &all_banks);
    let mut bank_extra_idx: Vec<Vec<(usize, bool)>> = vec![Vec::new(); all_banks.len()];
    for (ei, (target, shared)) in assignments.into_iter().enumerate() {
        if target == usize::MAX {
            for bi in 0..all_banks.len() {
                bank_extra_idx[bi].push((ei, shared));
            }
        } else {
            bank_extra_idx[target].push((ei, shared));
        }
    }
    for (bi, (bank, vb_idxs)) in banks_and_idxs.drain(..).enumerate() {
        let mut core = Vec::new();
        let mut extra_pool = Vec::new();
        for idx in vb_idxs {
            let e = &entries[idx];
            let ext = Path::new(&e.rel)
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if matches!(ext.as_str(), "ddb" | "ddi" | "vvd") {
                core.push(e.clone());
            } else if is_bank_extra(&e.rel) {
                extra_pool.push(e.clone());
            }
        }
        for &(ei, _shared) in &bank_extra_idx[bi] {
            let e = &outer_extras[ei];
            if is_bank_extra(&e.rel) {
                extra_pool.push(e.clone());
            }
        }
        write_bank_archive(&opts.out_dir, &bank, &core, &extra_pool)?;
    }
    Ok(())
}

fn safe_bank_archive_name(bank: &Bank) -> String {
    let clean = |s: &str| -> String {
        let t: String = s
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let t = t.trim_matches('_').to_string();
        if t.is_empty() {
            "voicebank".into()
        } else {
            t
        }
    };
    if bank.id.is_empty() || bank.name.ends_with(&format!("__{}", bank.id)) {
        format!("{}.tar.xz", clean(&bank.name))
    } else {
        format!("{}__{}.tar.xz", clean(&bank.name), clean(&bank.id))
    }
}

fn process_inno_bundle(
    bundle_root: &Path,
    exes: &[PathBuf],
    work: &Path,
    opts: &Options,
) -> Result<(), String> {
    let exe = exes
        .iter()
        .find(|e| is_inno_installer(e))
        .unwrap_or(&exes[0]);
    let exe_abs =
        fs::canonicalize(exe).map_err(|e| format!("canonicalize {}: {e}", exe.display()))?;
    let exe_str = exe_abs.to_string_lossy().into_owned();
    let inno_prog = find_innoextract(opts);
    let extract_dir = work.join("inno_extracted");
    fs::create_dir_all(&extract_dir).map_err(|e| e.to_string())?;
    let extract_dir = fs::canonicalize(&extract_dir).map_err(|e| e.to_string())?;
    println!("    extracting Inno Setup payload with {} ...", inno_prog);
    run_cmd(
        &inno_prog,
        &["-e", "-d", &extract_dir.to_string_lossy(), &exe_str],
        Some(bundle_root),
    )?;
    let mut files = Vec::new();
    walk_files(&extract_dir, None, &mut files)?;
    let mut entries = Vec::new();
    for p in files {
        let rel = p
            .strip_prefix(&extract_dir)
            .unwrap_or(&p)
            .to_string_lossy()
            .replace('\\', "/");
        let rel = rel.strip_prefix("app/").unwrap_or(&rel).to_string();
        if !is_allowed_attachment(&rel) {
            continue;
        }
        entries.push(ExtractedEntry { src: p, rel });
    }
    let mut banks_and_idxs = discover_banks_from_files(&entries)?;
    let all_banks: Vec<Bank> = banks_and_idxs.iter().map(|(b, _)| b.clone()).collect();
    let bank_idxs: Vec<usize> = banks_and_idxs
        .iter()
        .flat_map(|(_, v)| v.iter().copied())
        .collect();
    let mut extras: Vec<ExtractedEntry> = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        if !bank_idxs.contains(&i) {
            extras.push(ExtractedEntry {
                src: e.src.clone(),
                rel: e.rel.clone(),
            });
        }
    }
    let mut outer_paths = Vec::new();
    walk_files(bundle_root, None, &mut outer_paths)?;
    for p in outer_paths {
        let rel = p
            .strip_prefix(bundle_root)
            .unwrap_or(&p)
            .to_string_lossy()
            .replace('\\', "/");
        if is_allowed_attachment(&rel) {
            extras.push(ExtractedEntry { src: p, rel });
        }
    }
    let assignments = assign_extras(&extras, &all_banks);
    let mut bank_extra_idx: Vec<Vec<(usize, bool)>> = vec![Vec::new(); all_banks.len()];
    for (ei, (target, shared)) in assignments.into_iter().enumerate() {
        if target == usize::MAX {
            if all_banks.is_empty() {
                continue;
            }
            for bi in 0..all_banks.len() {
                bank_extra_idx[bi].push((ei, shared));
            }
        } else {
            bank_extra_idx[target].push((ei, shared));
        }
    }
    for (bi, (bank, vb_idxs)) in banks_and_idxs.drain(..).enumerate() {
        let mut core = Vec::new();
        let mut extra_pool = Vec::new();
        for idx in vb_idxs {
            let e = &entries[idx];
            let ext = Path::new(&e.rel)
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if matches!(ext.as_str(), "ddb" | "ddi" | "vvd") {
                core.push(e.clone());
            } else if is_bank_extra(&e.rel) {
                extra_pool.push(e.clone());
            }
        }
        for &(ei, _shared) in &bank_extra_idx[bi] {
            let e = &extras[ei];
            if is_bank_extra(&e.rel) {
                extra_pool.push(e.clone());
            }
        }
        write_bank_archive(&opts.out_dir, &bank, &core, &extra_pool)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dir(tag: &str) -> PathBuf {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("v4-converter-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn bmp_header(width: u32, height: u32) -> Vec<u8> {
        let mut b = vec![0u8; 54];
        b[..2].copy_from_slice(b"BM");
        b[18..22].copy_from_slice(&(width as i32).to_le_bytes());
        b[22..26].copy_from_slice(&(height as i32).to_le_bytes());
        b
    }

    #[test]
    fn parses_vvd_voice_name_and_id() {
        let root = test_dir("vvd");
        let path = root.join("test.vvd");
        let plain = "\"ID\":=:\"VOCALOID:VIRTUAL:VOICE\"\u{17}\u{10}\"VOICEIDSTR\":=:\"ABC123\"\u{17}\u{10}\"VOICENAME\":=:\"RIN_SP\"\u{17}\u{10}";
        let encoded: Vec<u8> = plain.bytes().map(|b| b ^ 0x1a).collect();
        fs::write(&path, encoded).unwrap();
        assert_eq!(
            parse_vvd_meta(&path),
            (Some("RIN_SP".to_string()), Some("ABC123".to_string()))
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn selects_portrait_and_icon_and_builds_clean_json() {
        let root = test_dir("art");
        let bg = root.join("install_bg.bmp");
        let wizard = root.join("wizard_image.bmp");
        fs::write(&bg, bmp_header(1920, 1080)).unwrap();
        fs::write(&wizard, bmp_header(164, 314)).unwrap();
        let entries = vec![
            ExtractedEntry {
                src: bg,
                rel: "tmp/install_bg.bmp".into(),
            },
            ExtractedEntry {
                src: wizard,
                rel: "tmp/wizard_image.bmp".into(),
            },
            ExtractedEntry {
                src: root.join("readme.txt"),
                rel: "readme.txt".into(),
            },
        ];
        let (icon, portrait) = select_artwork(&entries);
        assert_eq!(portrait, Some(1));
        assert_eq!(icon, Some(1));
        let bank = Bank {
            name: "RIN_SP".into(),
            stem: "CV_RIN".into(),
            id: "BCNFC323LB2LZCD4".into(),
        };
        let json = build_voicebank_json(
            &bank,
            "CV_RIN.ddb",
            "CV_RIN.ddi",
            Some("CV_RIN.vvd"),
            Some("wizard_image.bmp"),
            Some("wizard_image.bmp"),
        );
        assert!(json.contains(r#""format": "vocaloid4-voicebank""#));
        assert!(json.contains(r#""name": "RIN_SP""#));
        assert!(json.contains(r#""icon": "wizard_image.bmp""#));
        assert!(json.contains(r#""portrait": "wizard_image.bmp""#));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn writes_clean_v4_archive_with_breaths() {
        let root = test_dir("breaths");
        let src = root.join("src");
        fs::create_dir_all(&src).unwrap();
        let ddb = src.join("CV_RIN.ddb");
        let ddi = src.join("CV_RIN.ddi");
        let vvd = src.join("CV_RIN.vvd");
        let breath = src.join("RIN_V4X_Power_br01.wav");
        let breath2 = src.join("RIN_V4X_Warm_br01.wav");
        let wizard = src.join("wizard_image.bmp");
        for (path, bytes) in [
            (&ddb, b"DDB".as_slice()),
            (&ddi, b"DDI".as_slice()),
            (&vvd, b"VVD".as_slice()),
            (&breath, b"RIFFWAVE".as_slice()),
            (&breath2, b"RIFFWAVE".as_slice()),
            (&wizard, &bmp_header(164, 314)),
        ] {
            fs::write(path, bytes).unwrap();
        }
        let bank = Bank {
            name: "RIN_SP".into(),
            stem: "CV_RIN".into(),
            id: "BCNFC323LB2LZCD4".into(),
        };
        let core = vec![
            ExtractedEntry {
                src: ddb,
                rel: "RIN_SP/CV_RIN.ddb".into(),
            },
            ExtractedEntry {
                src: ddi,
                rel: "RIN_SP/CV_RIN.ddi".into(),
            },
            ExtractedEntry {
                src: vvd,
                rel: "RIN_SP/CV_RIN.vvd".into(),
            },
        ];
        let extras = vec![
            ExtractedEntry {
                src: wizard,
                rel: "Wav_Breaths/wizard_image.bmp".into(),
            },
            ExtractedEntry {
                src: breath,
                rel: "Wav_Breaths/RIN_V4X_Power/RIN_V4X_Power_br01.wav".into(),
            },
            ExtractedEntry {
                src: breath2,
                rel: "Wav_Breaths/RIN_V4X_Warm/RIN_V4X_Warm_br01.wav".into(),
            },
        ];
        let out = root.join("out");
        fs::create_dir_all(&out).unwrap();
        write_bank_archive(&out, &bank, &core, &extras).unwrap();
        let archive_path = out.join("RIN_SP__BCNFC323LB2LZCD4.tar.xz");
        let file = File::open(&archive_path).unwrap();
        let xz = crate::lzma::XzReader::new(std::io::BufReader::new(file)).unwrap();
        let mut archive = tar::Archive::new(xz);
        let names: Vec<String> = archive
            .entries()
            .unwrap()
            .map(|entry| {
                entry
                    .unwrap()
                    .path()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert!(names.contains(&"RIN_SP/voicebank.json".to_string()));
        assert!(names.contains(&"RIN_SP/breaths/RIN_V4X_Power_br01.wav".to_string()));
        assert!(names.contains(&"RIN_SP/breaths/RIN_V4X_Warm_br01.wav".to_string()));
        assert!(names.contains(&"RIN_SP/wizard_image.bmp".to_string()));
        let _ = fs::remove_dir_all(&root);
    }
}
