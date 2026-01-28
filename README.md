# cr3-thumbfast

Ultra-fast extraction of embedded JPEG thumbnails from Canon CR3 files. The parser is intentionally minimal and mirrors LibRaw's CR3 thumbnail discovery for speed.

## Library usage

```rust
use cr3_thumbfast::{extract_best_thumbnail, Target};

let thumb = extract_best_thumbnail("/path/file.CR3", Target::Closest(2_500_000))?;
std::fs::write("thumb.jpg", thumb.bytes())?;
```

`Target::Closest` selects the JPEG thumbnail closest to the target size, preferring larger files on ties. `Target::Range` selects the largest thumbnail within a size window.

The default target is 2.5 MB (1 MB = 1,000,000 bytes).

## CLI

```bash
cargo run --bin cr3thumb -- /path/to/file.CR3
cargo run --bin cr3thumb -- /path/to/folder --target-mb 2.5
```

The CLI writes thumbnails into a `thumbnails/` subdirectory next to the input (or to the path provided with `--out`).

## Notes

- Uses memory mapping by default (feature `mmap`).
- Only scans the atoms needed for thumbnail discovery for minimal overhead.
