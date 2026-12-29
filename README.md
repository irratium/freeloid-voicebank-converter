# Freeloid Voicebank Converter

Converts VOCALOID4 and VOCALOID7 voicebank installers into clean archives compatible with Freeloid.

## Freeloid-compatible formats

### VOCALOID4 (`v4`)

- FreeArc bundles (`setup.bin` + installer/wrapper files)
- Inno Setup payload installers (requires `innoextract`)
- `.rar`, `.zip`, and `.7z` archives containing an installer (requires `7z`)
- Extracted installer directories or directories with multiple installers

One Freeloid-compatible `.tar.xz` archive is produced per voicebank:

```text
<VoiceName>__<ID>.tar.xz
└── <VoiceName>/
    ├── voicebank.json
    ├── <name>.ddb
    ├── <name>.ddi
    ├── <name>.vvd
    ├── optional icon/portrait images
    └── breaths/*.wav (breath audio files, if present)
```

- `name` and `id` come from `.vvd` (`VOICENAME` / `VOICEIDSTR`), with filename/folder fallbacks.
- Breath audio files (`.wav`, `.flac`, `.aif`, `.aiff`, `.ogg`) found in the installer or next to it are preserved under `breaths/`.
- `voicebank.json` tells Freeloid the bank name, ID, files, and artwork paths.
- The archive is a `.tar.xz` LZMA2-compressed tarball. The converter uses the system C `liblzma` for XZ compression and FreeArc LZMA decompression.
- Only voicebank files, selected artwork, breath files, and `voicebank.json` are included.

### VOCALOID7 (`v7`)

- InstallShield voicebank installers (`.exe` or `.zip` containing the installer)
- Extracts the `.vmanifest` voicebank folder, skips installer banners, and rewrites `TModelName` to `VOCALOID7`
- Generates `character.txt` and `character.yaml` for Freeloid
- Produces one self-contained Freeloid-compatible ZIP:

```text
<folder>/
  <manifest>.vmanifest
  VOCALOID7.vtmg
  *.vtb2 / *.vpit
  character.txt
  character.yaml
  icons/portraits/style presets if present
```

> **VOCALOID7.vtmg is not included in this repository or in release binaries.**
> Obtain it separately from your own VOCALOID7 installation/data, then pass it with
> `--vtmg /path/to/VOCALOID7.vtmg`, set `VOCALOID7_VTMG`, or place
> `VOCALOID7.vtmg` next to the V7 installer.

## Requirements

- Rust toolchain (`cargo`)
- `liblzma` (Linux packages `xz` / `xz-devel`, runtime `liblzma5`)
- `7z` in `PATH` for V4 outer `.rar`/`.zip`/`.7z` inputs
- `innoextract` for V4 Inno Setup payload installers

## Build

```bash
cargo build --release --offline
```

## Usage

```bash
freeloid-voicebank-converter v4 [OPTIONS] <INPUT>...
freeloid-voicebank-converter v7 [OPTIONS] <INPUT.exe|zip> <OUTPUT.zip>
```

V4 options:

- `-o, --out <DIR>` — output directory (default: `./voicebank_archives`)
- `--keep-temp` — keep temporary directories for debugging
- `--7z <PATH>` — path to `7z`
- `--innoextract <PATH>` — path to `innoextract`

V7 options:

- `--vtmg <PATH>` — `VOCALOID7.vtmg` timing model (required; see note above)
- `--folder <NAME>` — top-level folder inside the ZIP (default: voicebank folder)
- `--list` — list voicebank files without writing a ZIP

## Limitations

- V4: InstallShield/MSI/CAB packages and unsupported FreeArc compression methods are rejected with an explicit error.
- V7: outputs ZIP; split or obfuscated InstallShield files are not supported.
