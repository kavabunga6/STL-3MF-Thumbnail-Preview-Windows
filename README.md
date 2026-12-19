# STL, 3MF & STEP Thumbnail Preview for Windows

Local 3D thumbnails in Windows 10 and 11 File Explorer. The x64 Shell handlers
return static bitmaps to Explorer's thumbnail cache. They do not launch a CAD
application, open a viewer, contact a server or change the program that opens a file.

[Download 1.5.2 for Windows x64](https://github.com/kavabunga6/STL-3MF-Thumbnail-Preview-Windows/releases/download/v1.5.2/STL-3MF-Thumbnail-Preview-Windows-1.5.2.exe) ·
[SHA-256](https://github.com/kavabunga6/STL-3MF-Thumbnail-Preview-Windows/releases/download/v1.5.2/SHA256SUMS.txt) ·
[Release notes](https://github.com/kavabunga6/STL-3MF-Thumbnail-Preview-Windows/releases/tag/v1.5.2) ·
[Build from source](#build-from-source) · [Русский](#русский)

| G-code toolpaths | 3MF slicer image | STEP assembly | STL, 750k faces |
| :---: | :---: | :---: | :---: |
| ![3DBenchy reconstructed from extrusion paths](docs/images/gcode-benchy.png) | ![Embedded orange cylinder from a 3MF file](docs/images/3mf-cover.png) | ![Two instances of a mounting flange](docs/images/step-assembly.png) | ![Dense sphere with a continuous shaded surface](docs/images/stl-sphere.png) |

Actual 256 × 256 thumbnails returned by the 1.5.0 Windows Shell provider.
[See before and after images and timings](docs/slicer-benchmarks.md#preview-comparison).

## Supported formats

| Files | Handler in 1.5.2 |
| --- | --- |
| STL (binary and ASCII), OBJ, PLY (ASCII and both binary byte orders) | Rust mesh readers, SolidCraft camera and lighting, CPU depth buffer |
| STEP / STP | Rust and SolidCore for trimmed surfaces and assembly placements, indexed AP242 meshes and edge drawings |
| 3MF | Rust reads the slicer's PNG or JPEG and falls back to the 3MF mesh, including linked model parts |
| G-code (.gcode and .gco) | Rust selects the largest valid embedded PNG or JPEG and otherwise draws deposited material, including XY arcs |
| AMF, OFF | Buffered C# mesh renderer |
| SOLIDWORKS parts, assemblies, drawings, templates and eDrawings | Existing third-party thumbnail provider where available, otherwise C# extraction of the embedded preview |

Slicer previews preserve the original colours and proportions. Transparent
pixels blend into the thumbnail background. For large G-code files the image
search covers the first 2 MiB and last 1 MiB. Motion commands are read as
data only. The handler never contacts a printer.

STEP thumbnails can show holes, curved faces and repeated instances. A rejected
single solid may fall back to its edges. Unsupported, malformed or oversized
documents can return no thumbnail. Mesh previews use a single material and do
not load external textures. See the [native reader limits and architecture](native/README.md).

## Installation

The installer requires Windows 10 or 11 x64, the [.NET 6 Desktop Runtime x64](https://dotnet.microsoft.com/download/dotnet/6.0)
and administrator permission. The installer is unsigned. Windows may show an
unknown publisher warning. You can compare the output of
`Get-FileHash .\STL-3MF-Thumbnail-Preview-Windows-1.5.2.exe -Algorithm SHA256`
with the [published checksum](https://github.com/kavabunga6/STL-3MF-Thumbnail-Preview-Windows/releases/download/v1.5.2/SHA256SUMS.txt).

1. Run the installer, accept the UAC prompt and choose the file extensions.
   The current installer interface is in Russian. **Рекомендуемые** selects
   the recommended formats.
2. Select **Установить**. The installer stores the previous thumbnail associations
   and notifies the Shell without terminating Explorer or clearing the system thumbnail database.
3. Choose large or extra large icons in Explorer. Windows can reuse previously
   generated thumbnails until it refreshes its cache. Check that Explorer's
   “Always show icons, never thumbnails” setting is off.

<details>
<summary>Installer screenshot · Windows x64</summary>

![Version 1.5.0 setup with 3MF, G-code and STEP options](docs/images/installer.png)

</details>

## Explorer reliability in 1.5.2

The file-based Rust handler allows other applications to save the model while
a thumbnail is open. STEP and large buffered models render in a short-lived
local process limited to 512 MiB. An eight-second request budget covers
stream checks, cache waits and worker execution. A timed-out worker returns
no image. An external stream call already in progress must return before
the handler can check the clock. Setup skips shared file classes that also
serve unrelated formats.

## Performance and resource use

- Rust reads Shell streams in blocks of up to 128 KiB. For binary STLs above
  262,144 triangles, one pass finds the bounds and a second draws all faces.
  When a large 3MF contains a thumbnail the reader seeks directly to the
  package directory, relationships and candidate images. Missing or damaged
  pictures fall back to streaming the model XML within the geometry limits.
- A content-keyed LRU retains up to 32 MiB of prepared geometry, decoded images
  and rendered pixels. Geometry and toolpaths require a full content hash.
  Embedded images use the selected part or both image search windows for
  large documents. Each caller receives its own bitmap. The final COM release drops the in-process cache.
- Managed handlers use a 64 KiB read window. Compound document scanning has a
  total byte and entry budget and releases discarded candidate images.
- Output is capped at 1024 × 1024. The renderer runs locally on the CPU.
  [Slicer measurements](docs/slicer-benchmarks.md) distinguish fresh and repeated
  requests. [Earlier CAD and mesh benchmarks](docs/native-benchmarks.md)
  document the native renderer's development.

## Build from source

Use PowerShell 7 on Windows x64 with the .NET 6 SDK, Rust 1.95 or later
(`x86_64-pc-windows-msvc`), Visual Studio C++ Build Tools, a Windows SDK and
`tar.exe`. The first build retrieves the pinned SolidCraft source and Cargo
dependencies. A prepared tree can use `-Offline`.

```powershell
# Build the DLLs and the installer, extract the package, and verify COM activation.
./scripts/build-installer.ps1

# Or run the full build, Rust tests, C# smoke tests, Clippy and a load/unload stress test.
./scripts/test-native.ps1 -Renders 1000
```

The installer is written to `artifacts/STL-3MF-Thumbnail-Preview-Windows-1.5.2.exe`
with a sibling SHA-256 file. Verification activates the staged DLLs using a
thread-local manifest. It requires no installation or registry writes.
`./scripts/build.ps1` builds the unpacked package only.

The [native development guide](native/README.md) covers the optional full
SolidCraft renderer and the comparison tool. The [managed regression checks](docs/render-benchmarks.md)
compare the C# providers in GitHub Actions. Run `test-native.ps1` for the
Rust tests, COM activation and resource checks.

## Uninstall

Use **Installed apps** in Windows or run the installed `uninstall.ps1` from
`%ProgramFiles%\Explorer3DPreview`. Associations still owned by this package are
restored. A handler selected by another application after installation is left alone.

## Русский

Версия 1.5.0 создаёт миниатюры STL, 3MF, OBJ, PLY, STEP, STP, GCODE и GCO
на Rust. Для 3MF и G-code сначала используется встроенная картинка PNG или
JPEG. Если её нет или она повреждена, движок показывает сетку или траектории
печати. Поддерживаются дуги, относительные и абсолютные координаты. Переезды
без экструзии и помеченные служебные линии скрыты. SolidCore восстанавливает
поверхности и расположение деталей сборки. Для SOLIDWORKS и eDrawings
сохраняется установленный обработчик. Если его нет, используется миниатюра из файла.

[Скачать 1.5.2 для Windows x64](https://github.com/kavabunga6/STL-3MF-Thumbnail-Preview-Windows/releases/download/v1.5.2/STL-3MF-Thumbnail-Preview-Windows-1.5.2.exe) · [Скриншот установщика](docs/images/installer.png)

Для установки нужны Windows 10 или 11 x64 и .NET 6 Desktop Runtime x64. Установщик
без цифровой подписи. Запустите EXE, подтвердите запрос Windows, отметьте форматы и нажмите **Установить**.
Выберите крупные значки в Проводнике. Старые миниатюры могут оставаться в
системном кэше до его обновления. Установщик не завершает процессы Проводника
и не меняет приложения для открытия файлов. Удаление доступно через параметры Windows.

В версии 1.5.2 обработчик Rust разрешает запись в файл во время просмотра.
Для STEP и крупных моделей в памяти используется отдельный процесс с лимитом
512 МиБ. На запрос отводится 8 секунд. Если расчёт не успел завершиться,
Проводник может показать значок файла. Внешний вызов чтения, который уже
начался, проверяется по времени после возврата управления.

[Замеры 3MF и G-code](docs/slicer-benchmarks.md) · [STL, OBJ, PLY и STEP](docs/native-benchmarks.md)

## Acknowledgements

Thanks to [@Digiamby](https://github.com/kavabunga6/STL-3MF-Thumbnail-Preview-Windows/pull/4) for the proposal, examples and regression
cases for embedded previews, toolpath rendering, large OBJ files and dense meshes.
3DBenchy by Creative Tools is used for the illustrated print comparison.

## License

Project code is distributed under the [MIT license](LICENSE). The installed
`Explorer3DPreview.NOTICES.txt` includes the notices for SolidCraft, SolidCore,
the adapted tessellator and the other bundled dependencies.
