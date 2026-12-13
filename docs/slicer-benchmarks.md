# 3MF and G-code thumbnails in 1.5.0

Measured on Windows 10 Pro x64 (19045), Ryzen 7 7700X, 64 GiB RAM,
Rust 1.100.1 MSVC and the .NET 6 x64 Desktop runtime. The
[full data](slicer-benchmarks.csv) covers 40 inputs at 256 and 1024 px.
Each row represents one file at one size. The sample set deliberately
includes small and broken inputs. Its aggregate ratios do not predict the
speed of a particular Explorer folder.

[PR #4](https://github.com/kavabunga6/STL-3MF-Thumbnail-Preview-Windows/pull/4)
inspired the embedded preview support, the purge-line regression case, and
the attention to tiny paths, tab-separated commands and large OBJ files.
The native implementation reuses the existing Rust mesh rasterizer and
Shell cache. It uses no System.Drawing or slicer process in production.
The baseline is the local 1.4.0 development package. The last public
version before 1.5.0 was 1.2.5. Neither 1.2.5 nor the PR itself was timed.

## Preview comparison

The left column shows the local 1.4.0 development build. The right column
shows 1.5.0. All images are unmodified provider output at 256 px.

| Input | Previous result | Updated result |
| --- | :---: | :---: |
| 3DBenchy from extrusion paths | ![Old flat silhouette](images/gcode-benchy-1.4.png) | ![Cabin, deck and chimney drawn from extrusion paths](images/gcode-benchy.png) |
| Priming line and 40-layer tower | ![Small tower and long priming stroke](images/gcode-prime-1.4.png) | ![Tower with all 160 segments](images/gcode-prime.png) |
| Circular G3 paths | ![Only the startup line](images/gcode-arcs-1.4.png) | ![Hollow cylinder reconstructed from arcs](images/gcode-arcs.png) |

The two files below have the same model data. These are both 1.5.0 results.

| 3MF mesh fallback | 3MF with embedded PNG |
| :---: | :---: |
| ![Cylinder rendered from the model](images/3mf-mesh.png) | ![Slicer's embedded cylinder image](images/3mf-cover.png) |

## Timings

The 1.4.0 provider used C# for G-code and Rust for 3MF. Both use Rust
in 1.5.0. All numbers are milliseconds. Speedup divides the first request
in 1.4.0 by the first request in 1.5.0. Repeat requests use the same
size and a live native factory. Time includes opening an IStream, creating
and initializing a provider and returning a fresh HBITMAP. It excludes
saving PNGs, Explorer's thumbnail database, installer startup and disk
cache eviction. The C# comparison uses reflection. Treat small
differences of tenths of a millisecond cautiously.

The final optimization writes scaled covers into the output buffer and
composites alpha in place. All 36 picture rows were retimed on the DLL
extracted from the final installer. They match the preceding 1.5.0 frames
exactly. The 44 path and mesh rows retain their original 1.5.0 timings
from before this image-only change. The stress and cover checks were
repeated on the packaged DLL. Its SHA-256 is
`C2EF61795728232FD09104C14F41C7F9CE4EAD8194AA59455FFFCEDBEA892FD6`.

The stress runs used 13 inputs in both DLL reload and retained-module modes.
Across 2,048 requests per mode, the process started and finished with 207
handles, zero GDI objects, one USER object and ten threads. The process
heap's live allocation size decreased in both runs. Private bytes
fluctuated, which is expected for cached allocations. A separate 768-call
STA activation check ended with unchanged GDI, USER and handle counts.
These finite checks cannot rule out every possible leak.

| File | Source | 1.4 @256 | 1.5 @256 | Ratio | Repeat @256 | 1.4 @1024 | 1.5 @1024 | Ratio |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| benchy.gcode | paths | 116.64 | 24.46 | 4.77× | 1.58 | 180.40 | 45.70 | 3.95× |
| benchy-png.gcode | PNG | 123.89 | 3.17 | 39.04× | 1.33 | 186.94 | 5.17 | 36.17× |
| cube.gcode | paths | 141.50 | 6.78 | 20.87× | 0.28 | 558.12 | 19.24 | 29.01× |
| prime.gcode | paths | 2.27 | 1.98 | 1.15× | 0.13 | 12.32 | 7.88 | 1.56× |
| thin.gco | paths | 3.20 | 1.48 | 2.16× | 0.16 | 13.72 | 4.18 | 3.28× |
| tube.gcode | paths | 47.80 | 4.05 | 11.79× | 0.25 | 178.44 | 13.37 | 13.34× |
| preview.gcode | PNG | 47.12 | 1.15 | 40.81× | 0.23 | 158.30 | 3.03 | 52.26× |
| footer.gco | JPEG | 44.56 | 0.68 | 65.21× | 0.20 | 161.15 | 2.36 | 68.20× |
| arcs.gcode | paths | purge only | 3.75 | — | 0.14 | purge only | 12.98 | — |
| circle.gcode | paths | no frame | 3.62 | — | 0.14 | no frame | 13.33 | — |
| padded.gcode | JPEG | no frame | 4.00 | — | 1.26 | no frame | 5.08 | — |
| benchy.3mf | PNG | 82.34 | 1.03 | 79.68× | 0.36 | 93.21 | 2.85 | 32.65× |
| cube.3mf | PNG | 1.52 | 0.96 | 1.59× | 0.15 | 7.62 | 2.99 | 2.55× |
| plate.3mf | PNG | 60.01 | 0.91 | 66.26× | 0.19 | 69.90 | 2.92 | 23.93× |
| opc.3mf | JPEG | 62.23 | 0.55 | 112.70× | 0.27 | 67.63 | 2.15 | 31.51× |
| padded.3mf | PNG | no frame | 0.84 | — | 0.18 | no frame | 2.77 | — |
| broken.3mf | mesh | 65.23 | 65.04 | 1.00× | 0.92 | 76.70 | 74.90 | 1.02× |
| mesh.3mf | mesh | 65.20 | 65.94 | 0.99× | 0.90 | 79.34 | 77.55 | 1.02× |
| auto_pa_line_dual.3mf | PNG | 1.01 | 0.85 | 1.19× | 0.11 | 3.95 | 3.05 | 1.29× |
| auto_pa_line_single.3mf | PNG | 1.00 | 0.87 | 1.15× | 0.11 | 3.70 | 2.72 | 1.36× |

Each of the three series uses two warm-ups and seven timed calls per case.
The table takes the median of those three medians. Ordering alternates
within each run. Each fresh interval starts with an empty provider cache.
A repeat and a 256 → 1024 resize must match a fresh render exactly.
The 256 px CSV row holds the resize time. Eight rows have no meaningful
baseline because 1.4.0 either failed or showed only a priming stroke.
The counts below include even very small timing differences.

| Source | Comparable cases | Faster in 1.5 | Median ratio |
| --- | ---: | ---: | ---: |
| All comparable inputs | 72 | 62 | 2.11× |
| G-code, toolpaths | 18 | 18 | 4.16× |
| G-code, embedded image | 6 | 6 | 46.53× |
| 3MF, embedded image | 26 | 26 | 3.09× |
| 3MF, mesh fallback | 22 | 12 | 1.00× |

## Visual checks

- The original OrcaSlicer G-code for 3DBenchy has no embedded preview.
  The new Z-up depth render separates the hull, windows, cabin and chimney.
  The comparison G-code with PNG is a controlled copy of that export
  with a 512 × 512 PNG from the matching 3MF inserted in comments.
  Its output is identical to the 3MF output at both icon sizes.
- The 40-layer square from PR #4 retains all 160 wall segments after
  removing three separate startup segments. It matches the same job
  without priming. A 100 × 1 mm wall retains both short ends.
  Full G3 circles produce the same cylinder with or without the prime line.
  Previously only the prime line appeared, or there was no frame.
- Corrupt G-code and 3MF covers produce exactly the same images as
  corresponding fixtures without a cover. All 22 comparisons using a 3MF
  mesh match 1.4.0 pixel for pixel. Another 25 unchanged inputs (STL, OBJ,
  PLY, STEP/STP and 3MF) match at both sizes, 50/50. File and stream
  initialization agree on all 30 G-code frames.
- The provider was tested against an independent GDI+ decode and
  background composition at source size on 17 inputs. Of 14 PNG cases,
  eight match exactly, and six differ by at most one RGB level due to
  premultiplied alpha rounding. Three cases using the same JPEG have a
  maximum difference of four levels and mean absolute error 0.089 out
  of 255 per channel. These checks cover source fidelity. A slicer image
  may have a different view, colours or content from the model. In
  particular, the calibration-line projects show the slicer's lines and
  omit helper solids. Enlarging a small image cannot restore mesh detail.
- A 3,448,572-byte OrcaSlicer 3MF required 150,694 bytes of IStream reads.
  An 85,800,092-byte synthetic 3MF required 110,347 bytes. A 100,817,150-byte
  G-code fixture required 3,145,728 bytes, covering the header and footer.
  Larger G-code files can miss a preview outside the first 2 MiB and last
  1 MiB. Unsupported QOI blocks and invalid images fall back to paths
  when possible. A 3MF without usable artwork has a 64 MiB archive limit
  for geometry. See the [complete bounds](../native/README.md#slicer-previews).

## Reproducing the checks

The comparison suite includes two local OrcaSlicer 2.5.3 exports (cube and
3DBenchy), 15 distinct 3MF examples bundled with AnycubicSlicerNext and
OrcaSlicer, and local generated inputs. 3DBenchy is by Creative Tools.
Printer settings and slicer revisions change the toolpaths and pictures.
Neither slicer is a runtime dependency. The synthetic set can be recreated
from this checkout with an empty output directory. The historical comparison needs a saved 1.4.0
package. For a fresh checkout, use `--pair -` with the current DLL to time
new thumbnails, repeats and resizing without a baseline. See [build instructions](../native/README.md#build-and-verification).

```powershell
$bench = 'Explorer3DPreview.Benchmarks/bin/x64/Release/net6.0-windows/Explorer3DPreview.Benchmarks.dll'
$compare = 'native/compare/bin/x64/Release/net6.0-windows/Compare.dll'
$old = 'artifacts/rust-preview/setup-1.4.0/verify'
$new = 'artifacts/rust-preview/setup-1.5.0/verify/Explorer3DPreview.Native.dll'
$set = 'artifacts/slicer-inputs'
dotnet $bench --slicer-fixtures $set
$paths = @("$set/tube.gcode", "$set/prime.gcode", "$set/preview.gcode", "$set/footer.gco", "$set/arcs.gcode")
$parts = @("$set/plate.3mf", "$set/opc.3mf", "$set/mesh.3mf", "$set/broken.3mf")
foreach ($n in 1..3) {
    $out = "artifacts/slicer-rerun-$n"
    dotnet $compare "$old/Explorer3DPreview.dll" $new "$out/code" @paths
    dotnet $compare --pair "$old/Explorer3DPreview.Native.dll" $new "$out/3mf" @parts
    dotnet $compare --pair - $new "$out/large" "$set/padded.3mf"
}
dotnet $compare --covers $new artifacts/cover-check "$set/plate.3mf" "$set/original.png" "$set/footer.gco" "$set/original.jpg"
dotnet $compare --stress $new 2048 @paths @parts
dotnet $compare --stress-loaded $new 2048 @paths @parts
```
