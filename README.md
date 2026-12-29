# voicebank-installer-converter

Converts VOCALOID4 voicebank installers into clean, ready-to-import ZIP archives.

## Supported inputs

- VOCALOID4 FreeArc bundles (`setup.bin` + installer/wrapper files)
- Inno Setup payload installers (requires `innoextract`)
- `.rar`, `.zip`, and `.7z` archives containing an installer (requires `7z`)
- Extracted installer directories
- Directories containing multiple installers/archives

A single installer may contain multiple voicebanks; one ZIP is produced per voicebank.

## Output format

```text
<VoiceName>__<ID>.zip
└── <VoiceName>/
    ├── voicebank.json
    ├── <name>.ddb
    ├── <name>.ddi
    ├── <name>.vvd
    └── optional icon/portrait images
```

Only voicebank files, selected artwork, and `voicebank.json` are included. Installer junk such as `extras/tmp`, readmes, and license files is omitted.

`voicebank.json`:

```json
{
  "format": "vocaloid4-voicebank",
  "format_version": 1,
  "name": "RIN_SP",
  "id": "BCNFC323LB2LZCD4",
  "ddb": "CV_RIN.ddb",
  "ddi": "CV_RIN.ddi",
  "vvd": "CV_RIN.vvd",
  "icon": "wizard_image.bmp",
  "portrait": "wizard_image.bmp"
}
```

- `name` and `id` are read from `.vvd` (`VOICENAME` / `VOICEIDSTR`), with filename/directory fallbacks.
- `icon` and `portrait` point to artwork found in the installer when available. If only one image is found, it is used for both fields.
- ZIP entries are stored uncompressed for speed and to preserve the original files bit-for-bit.

## Requirements

- Rust toolchain (`cargo`)
- `liblzma`
- `7z` in `PATH` for outer `.rar`/`.zip`/`.7z` archives (optional if inputs are already extracted)
- `innoextract` for Inno Setup payload installers

## Build

```bash
cargo build --release --offline
```

## Usage

```bash
voicebank-installer-converter -o out /path/to/installer_or_archive
voicebank-installer-converter -o out /path/to/extracted_installer_dir
```

Options:

- `-o, --out <DIR>` — output directory (default: `./voicebank_archives`)
- `--keep-temp` — keep temporary directories for debugging
- `--7z <PATH>` — path to `7z`
- `--innoextract <PATH>` — path to `innoextract`

## Limitations

- InstallShield, MSI, and CAB packages are not supported.
- Unsupported FreeArc compression methods fail with an explicit error.
