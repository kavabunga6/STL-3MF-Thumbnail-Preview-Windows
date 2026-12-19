# Native 3D thumbnails

The Windows x64 COM provider in 1.5.2 handles STL, 3MF, OBJ, PLY,
STEP/STP and G-code (.gcode, .gco).
The installer uses `Explorer3DPreview.Native.dll` with CLSID
`{A6363CB0-45E3-4E0C-B7E8-35D82D88AC72}`. The development binaries keep
their original `explorer_stl` file names. Both implement the same COM class.
The optional reference renderer is only for comparison.

## Input and output

File and Shell stream initialization share byte-based format detection.
Embedded previews retain their colours. Meshes and print paths use a blue
material. Mesh textures, point clouds and external libraries are unsupported.
References within a 3MF ZIP are resolved in memory. Preview generation
never downloads linked material or unpacks files on disk.

| Input | Geometry | Input limits |
| --- | --- | --- |
| STL | Binary and ASCII triangles. The production renderer streams large binary meshes at full coverage | 512 MiB binary, 128 MiB ASCII |
| 3MF | Internal PNG/JPEG, then OPC start part, meshes, nested components, transforms, linked parts and unit conversion | 512 MiB with an image, 64 MiB for geometry, 64 MiB combined model XML, 4,096 entries, 8 MiB directory, depth 32 |
| G-code / GCO | Embedded PNG/JPEG or positive extrusion along straight moves and XY arcs | 512 MiB of text, 64 KiB per motion line, at most 1,048,576 stored strokes |
| OBJ | Positive and relative indices, optional texture/normal indices, line continuation, concave polygons | 64 MiB |
| PLY | ASCII and both binary byte orders, typed properties, polygon faces | 64 MiB |
| STEP / STP | Part 21 B-reps, trimmed surfaces, assembly placements, indexed AP242 patches and edge drawings | 32 MiB, 300,000 entities, 30,000 surfaces, 4,096 bodies |

In-memory scenes hold at most two million triangles. Large binary STL files
can exceed that count in the production renderer. The optional reference
renderer accepts up to 800,000 triangles per scene. Additional limits bound
instancing, polygon triangulation and raster work. Inputs that exceed these
budgets can fail. The COM adapter returns a fresh, opaque 32-bit HBITMAP,
clamped to 32–1024 pixels. The caller must delete each handle with `DeleteObject`.

## Slicer previews

- The 3MF reader honours internal OPC `/metadata/thumbnail` relationships.
  Conventional paths include `Metadata/thumbnail.png`, `Metadata/plate_1.png`
  and `Thumbnails/thumbnail.png`, with JPEG variants. It never follows an
  external relationship. An internal cover can work even without a readable
  model. At 1 MiB and above, the Shell uses bounded random reads with a
  32 MiB IO budget for the fast image search. Otherwise it reads the package
  in blocks. Geometry fallback stays within the 64 MiB archive limit.
- G-code comments may contain Base64 blocks marked `thumbnail`, `thumbnail_PNG`,
  `thumbnail_JPG`, `thumbnail_JPEG`, `png`, `jpg` or `jpeg`. The largest
  successfully decoded area wins. For files over 3 MiB the search covers
  complete lines in the first 2 MiB and last 1 MiB. Other embedded formats
  such as QOI and blocks outside these ranges do not supply a cover.
- The decoder accepts up to eight candidates, 8 MiB each, 4096 pixels per
  side, 4,194,304 pixels per image and twice that many across candidates.
  It ignores corrupt and fully transparent covers. Premultiplied BGRA,
  aspect-preserving bilinear scaling and compositing onto the opaque background
  avoid fringes around transparent edges. At large icon sizes the detail is
  limited by the source image.
- With no usable picture the G-code reader follows G0/G1 and XY G2/G3
  (relative I/J or signed R), interpolating Z. It handles G20/G21, G90/G91,
  M82/M83, G92, tabs, compact words, comments and line numbers. It never
  executes macros. Retractions, travel, labelled skirts, prime and wipe
  towers are skipped. A conservative check drops an unlabelled leading
  priming stroke only when it is long, low, narrow, open and separated
  from the rest of the print. Untagged service moves can remain visible.
- The Z-up path renderer draws round strokes into a depth buffer. Radius
  and horizontal spans are clipped in pixel space. Very large jobs use
  deterministic sampling with a raster work budget. Expansion is capped at
  1024 subdivisions per arc and 32 million generated strokes. This is a
  visual approximation of deposition. It does not simulate printer firmware.

## Rendering and lifetime

- The Shell keeps its normal process isolation. Requests share an eight-second
  budget across all passes. Read, seek and stat checks are cooperative. An
  underlying IStream call can exceed the budget until it returns.
- STEP and contiguous document buffers of 8 MiB or more use a sibling
  Explorer3DPreview.Worker.exe. The parent assigns the child to a Windows job
  with a 512 MiB commit limit before writing input. It sends dimensions, a
  length and bytes over a pipe, and accepts a complete BGRA frame only on
  successful exit. The job terminates on timeout or host exit. A blocked or
  missing worker returns no thumbnail. Streaming paths stay in the provider.
- Up to two isolated jobs run at once per host. Cache misses for identical
  documents share work. Different keys never share a render lock. Worker
  results are cached as pixels only. New sizes require another render.
- STEP parsing checks the normalized input against SolidCore's memory estimate
  before allocation and polls cancellation every 4096 instances. The final
  300,000 entity check also covers the last partial batch.
- The Shell apartment reads the IStream. Binary STL uses aligned blocks of
  at most 128 KiB and a bounded three-buffer pipeline for large inputs.
  Short reads, seeks and malformed or truncated data are checked.
- Binary STL meshes above 262,144 triangles exceed the 12 MiB scene budget.
  The production renderer measures the projected bounds in one pass and draws
  every triangle in a second pass. It rejects the frame if the input hashes
  differ. A repeat at the same size only has to read and hash the input once.
- The in-process LRU holds prepared meshes, toolpaths, decoded pictures
  and opaque pixels. Its limits are 64 entries, 32 MiB of payload and 12 MiB
  per prepared scene. Geometry and toolpaths require a BLAKE3 digest of
  the entire input. A partial match can skip decoding during hashing.
  Large image hits use separate digest domains for the selected 3MF part
  or both G-code scan windows and file length. Changed image selection and
  changes in the middle of a toolpath are tested. No source streams, paths
  or HBITMAPs are cached.
- A live COM factory, provider or server lock keeps the cache available.
  The final release drops it. The system thumbnail database is independent.
  Repeated requests still pay for reading, hashing and a new DIB. Large
  models can retain pixels without retaining geometry for a second size.
- The default renderer uses the SolidCraft camera and lighting, an
  orthographic depth buffer and four subpixel samples through 512 px.
  Large resident scenes use two independent depth buffers. Equal-depth ties follow
  input order. The `reference` feature uses the full SolidCraft CPU viewport
  for mesh geometry. Both builds share the slicer image and toolpath code.

## STEP

SolidCore reconstructs B-rep bodies, projects missing trim curves and
tessellates each body before applying its instance transforms. Fitting checks
shorter Hermite curves against the dense surface samples in 3D. A failed
abbreviated fit is retried at full density. The evaluator runs with 8 MiB stacks.

The [tessellator adapter](tess/build.rs) builds a private copy from the
verified SolidCore source in Cargo's output directory. It keeps the geometry
modules and upstream panic guard. Its [ordered map](tess/src/scoped.rs)
uses up to four scoped threads to avoid retaining process-global work queues
across DLL unloads. All workers finish before the COM call returns.

If a complete solid fails, an independent indexed AP242 mesh may still be
available. Assembly display representations use SolidCore's product transforms.
A single unplaced body with rejected topology can show its edges. Pure wire
drawings support lines, circles, ellipses, polylines and trimmed B-splines.
A thumbnail is a display approximation. Unsupported STEP entities or failed
assembly placement can leave a file without a preview.

## Build and verification

Run from the repository root in PowerShell 7 on Windows x64. Install Rust
1.95 or later with the `x86_64-pc-windows-msvc` target, Visual Studio C++
Build Tools, a Windows SDK and .NET 6 SDK including the Desktop runtime.

```powershell
./scripts/build-native.ps1
./scripts/build-native.ps1 -Reference
./scripts/test-native.ps1 -Offline -Renders 1000
```

The first build obtains [SolidCraft and SolidCore](https://github.com/tangency-labs/solidcraft/tree/f83b464701fdcd496b37fd740320d0d22e3e97fa)
and Cargo dependencies. The [source lock](../scripts/solidcraft.lock.json)
records the revision, SHA-256 digests and extracted paths. Run the build
script before invoking Cargo on a new checkout. The installer includes an optimized DLL and the matching worker executable.
Both use a statically linked MSVC runtime. The first
kernel build can take several minutes.

For edits to the Rust code, the short local test path after preparing the cache is

```powershell
cargo test --manifest-path native/Cargo.toml --locked --offline --config 'profile.dev.debug=0'
cargo test --manifest-path native/Cargo.toml --locked --offline --config 'profile.dev.debug=0' --features reference
```

Generate reproducible synthetic inputs in an empty directory with the
benchmark tool. The set includes STL spheres with 750,000, 1,500,000 and
3,000,000 triangles, two 3MF height fields and intentionally invalid input.
It takes about 260 MiB on disk. Select valid samples for timing.

```powershell
$bench = 'Explorer3DPreview.Benchmarks/bin/x64/Release/net6.0-windows/Explorer3DPreview.Benchmarks.dll'
dotnet $bench --fixtures artifacts/native-inputs
# Separate opt-in suite with 3MF metadata, G-code paths and padded IO cases.
dotnet $bench --slicer-fixtures artifacts/slicer-inputs
```

The test assembly in `native/tests/fixtures/flange-pair.stp` contains two
80 × 56 × 20 mm flange instances, 100 mm apart. Tests check through-holes,
curved surfaces, mesh seams, unit conversion, instance transforms, invalid
inputs, cache invalidation, COM ownership and outstanding Rust allocations.

## Measure

Use trusted DLLs and local models. The comparison tool loads binaries into
its own process without registration. The packaging script builds the tool.
Use a fresh output directory for each run.

```powershell
$runner = 'native/compare/bin/x64/Release/net6.0-windows/Compare.dll'
$out = 'artifacts/rust-preview'
$package = "$out/setup-1.5.0/verify"
$native = "$package/Explorer3DPreview.Native.dll"
$models = @('native/tests/fixtures/flange-pair.stp', 'C:\models\part.stl', 'C:\models\part.3mf')

dotnet $runner --activate $package
dotnet $runner --stress $native 10000 @models
dotnet $runner --stress-loaded $native 10000 @models
dotnet $runner --peak $native $models[0]
dotnet $runner --covers $native "$out/covers" artifacts/slicer-inputs/plate.3mf artifacts/slicer-inputs/original.png
dotnet $runner --pair 'C:\baseline\explorer_stl.dll' $native "$out/pair" @models
dotnet $runner 'C:\baseline\Explorer3DPreview.dll' $native "$out/managed" @models
dotnet $runner 'C:\baseline\Explorer3DPreview.dll' "$out/explorer_stl_reference.dll" "$out/reference" @models
```

`--activate` uses a temporary manifest in a writable staging directory.
It checks the path of each activated COM server, then measures handles
and GDI/USER objects across 768 further activations on an STA thread.
`--stress` alternates stream and file initialization, releases factories and
cycles DLL loads, including malformed streams. `--stress-loaded` keeps a
loader reference through the same workload. Both report handle counts,
GDI/USER objects, threads, private bytes, and allocated and committed bytes
in the Windows process heap. The stress check fails on sustained growth
of live allocations above 4 KiB per batch for eight consecutive batches.
It keeps the complete trace so the two modes can be compared.
`--peak` measures a fresh host for one model.

`--pair` compares two Rust DLLs with provider caching reset. It records
immediate repeats and a 256 → 1024 resize, validates both against a fresh
render and saves per-pixel comparisons. Managed comparisons use IStream by
default. Append `--file` for path-based initialization. Empty managed fields
mean C# failed. Both commands take the median of seven samples after two
warmups. Use `--pair -` in place of a baseline DLL when it cannot read a
document. `--covers` accepts pairs of input and original square image files
and checks the result against a separate decoder at the original size while
counting stream IO. See [slicer results](../docs/slicer-benchmarks.md) and
the [earlier mesh and CAD results](../docs/native-benchmarks.md).
