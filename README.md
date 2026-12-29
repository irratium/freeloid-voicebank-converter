# voicebank-installer-converter

Отдельный Rust-проект (внутри `vocaloid4`), который конвертирует
инсталляторы голосовых банков VOCALOID4 в ZIP-архивы по одному на каждый
голосовой банк.

## Что поддерживается

- **Обычные V4-инсталляторы**: Inno Setup-обёртка (`*.exe`, версии 5.5.x) +
  FreeArc-архив `setup.bin` + дополнительные файлы рядом (дыхания WAV,
  readme, Lua, JobPlugin, словари, мануалы и т.п.).
  - `setup.bin` распаковывается нативно на Rust: парсер FreeArc-структуры,
    потоковые фильтры `lzma`, `dict`, `delta`, `exe` (BCJ x86), `storing`,
    проверка CRC32 каждого файла.
  - Если в одном `setup.bin` несколько банков, на выходе будет несколько
    ZIP-архивов; дополнительные файлы раскладываются по банкам по имени/ID
    (общие файлы попадают в каждый архив).
- **Inno Setup payload-инсталляторы** (`setup.exe` + `setup-*.bin` или
  одни exe с встроенным payload, например Xin Hua V4 Chinese / PIAPRO pack):
  извлечение через `innoextract`. Для Inno Setup 6.3 нужен свежий
  `innoextract` (1.10-dev); если в репозитории есть
  `research/inno_test/innoextract-master/build/innoextract`, он берётся
  автоматически.
- Вход может быть:
  - `.rar` / `.zip` / `.7z` с инсталлятором внутри (распаковка через `7z`);
  - уже распакованной папкой инсталлятора;
  - папкой, в которой лежит несколько архивов/инсталляторов (обработает
    все по очереди).

## Выход

Для каждого банка создаётся чистый `<Имя>__<ID>.zip`:

```text
<Имя>/
  voicebank.json
  <stem>.ddb
  <stem>.ddi
  <stem>.vvd
  <icon/portrait images, если найдены>
```

- Имя банка берётся из `.vvd` (`VOICENAME`, например `RIN_SP` или
  `RIN_V4X_Warm`), fallback — stem `.ddi`.
- `ID` берётся из `.vvd` (`VOICEIDSTR`), fallback — имя папки банка.
- В ZIP попадают только файлы банка (`.ddb`, `.ddi`, `.vvd`), выбранные
  портрет/иконка и `voicebank.json`; `extras/tmp`, лицензии, readme и прочий
  мусор установщика не сохраняются.
- `voicebank.json` — небольшой файл с именем, ID, относительными путями к
  файлам банка и картинкам:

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

- Картинки выбираются из изображений установщика/дополнительных файлов:
  по имени (`icon`/`logo`/`avatar`, `portrait`/`standing`/`character`/`wizard`)
  и пропорциям (квадрат — иконка, вертикальная — портрет). Если найден только
  один тип картинки, он записывается и как `icon`, и как `portrait`; Freeloid
  сам делает квадратную иконку и обрезанный портрет.
- ZIP пишется методом `store` (без пережатия) — быстро и побитово сохраняет
  содержимое файлов; большие DDB не пережимаются повторно.

## Сборка

Нужны:

- Rust (`cargo`);
- системная `liblzma` (заголовок/библиотека, на Linux обычно пакет `xz`/`xz-devel`);
- `7z` в PATH (или `--7z <path>`) для распаковки внешних `.rar/.zip/.7z`;
- `innoextract` (или `--innoextract <path>`) только для payload-инсталляторов.

```bash
cd voicebank-installer-converter
cargo build --release --offline
```

## Использование

```bash
./target/release/voicebank-installer-converter -o out /path/to/AZUKI.rar
./target/release/voicebank-installer-converter -o out /path/to/extracted_installer_dir
./target/release/voicebank-installer-converter -o out /path/to/folder_with_many_archives
```

Опции:

- `-o, --out <DIR>` — папка результатов (по умолчанию `./voicebank_archives`);
- `--keep-temp` — не удалять временные папки (для отладки);
- `--7z <PATH>` — путь к `7z`;
- `--innoextract <PATH>` — путь к `innoextract`.

Временные каталоги создаются внутри output-папки как `.tmp-*` и удаляются
автоматически после обработки каждого входа (в том числе при ошибке).

## Ограничения

- Проприетарные InstallShield/MSI/CAB-пакеты (например внутренний
  `MIKU V4X Installer` в `HATSUNE MIKU V4X.zip`) не разбираются — это не
  FreeArc/Inno Setup payload.
- Неподдерживаемые методы сжатия FreeArc (если встретятся вне `lzma`,
  `dict`, `delta`, `exe`, `storing`) вернут явную ошибку.
